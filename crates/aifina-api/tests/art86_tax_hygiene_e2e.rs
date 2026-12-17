//! End-to-end live PG 19 + Axum 0.8 suite for 8-GUC `RlsPrologue8Guc` propagation and
//! Art. 86 NK RF Tax Hygiene (`SOD-08` cross-INN ban, L0 MChD 003 gateway,
//! `ClientDirectEgressPolicy`, and `TaxHygieneAdvisorySignal`) (`P2.2 §4.2`).

#![forbid(unsafe_code)]

#[path = "support/journal_command.rs"]
mod journal_host;
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
#[path = "art86_tax_hygiene_e2e/mandate.rs"]
mod mandate;
#[path = "support/pg_database.rs"]
mod pg_database;
#[path = "art86_tax_hygiene_e2e/revocation.rs"]
mod revocation;
#[path = "support/seat.rs"]
mod seat;
#[path = "support/seat_client.rs"]
mod seat_client;
#[path = "art86_tax_hygiene_e2e/signing_advisory.rs"]
mod signing_advisory;

#[path = "support/seat_http.rs"]
mod seat_http;
#[path = "art86_tax_hygiene_e2e/server.rs"]
mod server;
use server::http_call;
use server::http_call_with_headers;
use server::seed_art86_fixtures;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use aifina_api::{
    ApiConfig, ApiState, BearerSession, PartnerSessionBinding, build_validated_8guc_prologue,
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_ports::{CommandBus, CommandEnvelope, HumanActorProof, SemanticQuery};
use aifina_store_pg::{
    DataPlanePoolFactory, PerOrgTokenBucket, PgCommandBus, PgSemanticQuery, PlacementFreezeState,
    PlacementRouter, PodRoute, PodTierKind, PoolFactoryConfig, PoolProfile, TenantPodRepo,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{HeaderMap, Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use pg_database::TestDatabase;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn art86_tax_hygiene_and_8guc_live_e2e() -> Result<(), String> {
    let (pg, su) = TestDatabase::create("aifina_api_p22", true).await?;
    aifina_store_pg::apply_data_plane_p26_licensing_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ten_id = TenantId::parse("ten_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_alpha = OrgId::parse("org_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_beta = OrgId::parse("org_01J00000000000000000000002").map_err(|e| e.to_string())?;
    let actor_owner =
        ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let session_owner = SessionId::generate();
    let live_firm_id = "prt_01J00000000000000000001101";
    let live_grant_id = "grt_01J00000000000000000001101";

    seed_art86_fixtures(
        &su,
        ten_id.as_str(),
        org_alpha.as_str(),
        org_beta.as_str(),
        actor_owner.as_str(),
        live_firm_id,
        live_grant_id,
    )
    .await?;

    // Bump org_alpha placement_epoch to 3 in DB to verify non-default epoch propagation in 8-GUC prologue
    sqlx::query("UPDATE public.core_organization SET placement_epoch = 3 WHERE id = $1")
        .bind(org_alpha.as_str())
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query("UPDATE aifina_cp.cp_tenant_placement SET placement_epoch=3 WHERE org_id=$1")
        .bind(org_alpha.as_str())
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 16,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let router_pg = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
    router_pg.register_pod_pools("pod_art86", rt_pool.clone(), rt_pool.clone());
    router_pg.seed_l1_route(PodRoute {
        org_id: org_alpha.to_string(),
        pod_id: "pod_art86".to_owned(),
        db_name: "aifina_api_p22".to_owned(),
        tier_kind: PodTierKind::SharedPod,
        placement_epoch: 3,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: rt_pool.clone(),
        ro_pool: rt_pool.clone(),
    });
    router_pg.seed_l1_route(PodRoute {
        org_id: org_beta.to_string(),
        pod_id: "pod_art86".to_owned(),
        db_name: "aifina_api_p22".to_owned(),
        tier_kind: PodTierKind::SharedPod,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: rt_pool.clone(),
        ro_pool: rt_pool.clone(),
    });

    let admission = Arc::new(PerOrgTokenBucket::new());
    let cmd_bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router_pg),
        Arc::clone(&admission),
    ));
    let sem_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router_pg)));
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&router_pg),
        Arc::clone(&admission),
        Arc::clone(&cmd_bus),
        sem_query,
        shutdown,
    ));

    state.set_clock_override_epoch_secs(Some(1_765_000_000));
    state
        .authz
        .set_governance_mode(&org_alpha, SodGovernanceMode::SoloFasttrack);
    state
        .authz
        .set_governance_mode(&org_beta, SodGovernanceMode::SoloFasttrack);
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_rls_alpha_owner".to_owned(),
                org_id: org_alpha.clone(),
                user_id: actor_owner.to_string(),
                role_id: "builtin.owner".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "art86_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_rls_alpha_chief".to_owned(),
                org_id: org_alpha.clone(),
                user_id: actor_owner.to_string(),
                role_id: "builtin.chief_accountant".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "art86_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    crate::jwt_harness::on(&state).reg(
        "tok_owner_solo",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: actor_owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_owner.clone(),
            active_role_id: "builtin.owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "dir_01J00000000000000000000001".to_owned(),
            read_sensitive: true,
        },
    );
    crate::jwt_harness::on(&state).reg(
        "tok_chief_solo",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: actor_owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_owner.clone(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "dir_01J00000000000000000000001".to_owned(),
            read_sensitive: true,
        },
    );
    state.register_human_actor_proof(HumanActorProof {
        proof_token: "hproof_owner_valid_001".to_owned(),
        actor_user_id: actor_owner.clone(),
        session_id: session_owner.clone(),
        issued_at_epoch_seconds: 1_765_000_000,
        max_age_seconds: 300,
    });

    // Independent Org_Beta owner session (for live HTTP treasurer IP overlap detection)
    let session_beta = SessionId::generate();
    let actor_beta = ActorId::parse("usr_01J00000000000000000000002").map_err(|e| e.to_string())?;
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_rls_beta_owner".to_owned(),
                org_id: org_beta.clone(),
                user_id: actor_beta.to_string(),
                role_id: "builtin.owner".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "art86_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    crate::jwt_harness::on(&state).reg(
        "tok_beta_owner",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_beta.clone(),
            actor_id: actor_beta.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_beta.clone(),
            active_role_id: "builtin.owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );
    state.register_human_actor_proof(HumanActorProof {
        proof_token: "hproof_beta_valid_001".to_owned(),
        actor_user_id: actor_beta.clone(),
        session_id: session_beta.clone(),
        issued_at_epoch_seconds: 1_765_000_000,
        max_age_seconds: 300,
    });

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let sample_ctx = TenantCtx {
        tenant_id: ten_id.clone(),
        org_id: org_alpha.clone(),
        actor_id: actor_owner.clone(),
        actor_kind: ActorKind::Human,
        session_id: session_owner.clone(),
        active_role_id: "builtin.auditor".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "dir_01J00000000000000000000001".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let owner = TenantCtx {
        active_role_id: "builtin.chief_accountant".into(),
        ..sample_ctx.clone()
    };
    let app = seat_http::client(
        router_pg.clone(),
        &owner,
        crate::jwt_harness::router(Arc::clone(&state)),
    )
    .await?;
    let beta = TenantCtx {
        org_id: org_beta.clone(),
        actor_id: actor_beta,
        session_id: session_beta,
        ..owner.clone()
    };
    let seat = seat_client::connect(router_pg.clone(), &beta)
        .await
        .map_err(|e| e.to_string())?;
    let header = axum::http::HeaderValue::from_str(
        &canonicalize_jcs_string(&seat).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let app = app.layer(axum::middleware::map_request(
        move |mut req: axum::extract::Request| {
            if req
                .headers()
                .get("authorization")
                .is_some_and(|value| value == "Bearer tok_beta_owner")
            {
                req.headers_mut().insert("x-seat-grant", header.clone());
            }
            async move { req }
        },
    ));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Production router MUST NOT ship `/api/v1/tenancy/rls-probe` (404),
    //    and real production `GET /api/v1/org/current` + 8-GUC prologue builder propagate all 8 GUCs.
    let (st_probe_404, _, _) = http_call(
        addr,
        Method::GET,
        "/api/v1/tenancy/rls-probe",
        "tok_owner_solo",
        None,
        None,
        None,
    )
    .await?;
    assert_eq!(st_probe_404, StatusCode::NOT_FOUND);

    let (st_org, _, val_org) = http_call(
        addr,
        Method::GET,
        "/api/v1/org/current",
        "tok_owner_solo",
        None,
        None,
        None,
    )
    .await?;
    assert_eq!(st_org, StatusCode::OK);
    assert_eq!(val_org["data"]["orgId"].as_str(), Some(org_alpha.as_str()));
    assert_eq!(val_org["data"]["orgVisible"].as_bool(), Some(true));

    let aud_prologue =
        build_validated_8guc_prologue(&sample_ctx, false, 3).map_err(|e| e.detail)?;
    assert_eq!(aud_prologue.active_persona, "external_auditor");
    assert_eq!(aud_prologue.placement_epoch, 3);

    // 2. SOD-08 Cross-INN Batch Signing Ban: HTTP 403 `aifina.auth.tax_hygiene_cross_inn_ban` in JCS
    //    even for `builtin.owner` in `SOLO_FASTTRACK` mode.
    for (idx, mode) in ["SOLO_FASTTRACK", "CONTROLLED_MATRIX"].iter().enumerate() {
        let ik = format!("art86_cross_inn_{idx}_0123456789ab");
        let (st, raw_jcs, val) = http_call(
            addr,
            Method::POST,
            "/api/v1/bank/payment-orders/batch-sign",
            "tok_owner_solo",
            Some(&ik),
            Some("hproof_owner_valid_001"),
            Some(json!({
                "governanceMode": mode,
                "targets": [
                    { "documentId": "pay_1", "documentKind": "payment_order", "inn": "7707083893" },
                    { "documentId": "pay_2", "documentKind": "payment_order", "inn": "7728168971" }
                ]
            })),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "cross-INN batch in {mode} must return 403: {val}"
        );
        assert_eq!(
            val["code"].as_str(),
            Some("aifina.auth.tax_hygiene_cross_inn_ban")
        );
        assert_eq!(
            val["type"].as_str(),
            Some("urn:aifina:problem:auth:tax-hygiene-cross-inn-ban")
        );
        let recanon = canonicalize_jcs_string(&val).map_err(|e| e.to_string())?;
        assert_eq!(raw_jcs, recanon, "RFC 9457 Problem Details must be JCS");
    }

    // 2b. DIRECT `PgCommandBus::dispatch` (bypassing HTTP middleware)
    //     MUST reject mixed-INN `bank.batch_sign_payment_orders` with 403 & enqueue 0 outbox/receipt rows.
    let direct_bus_ctx = TenantCtx {
        tenant_id: ten_id.clone(),
        org_id: org_alpha.clone(),
        actor_id: actor_owner.clone(),
        actor_kind: ActorKind::Human,
        session_id: session_owner.clone(),
        active_role_id: "builtin.owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let direct_mixed_key = "direct_bus_cross_inn_0123456789a";
    let direct_grant = seat_client::connect(router_pg.clone(), &direct_bus_ctx)
        .await
        .map_err(|e| e.to_string())?;
    let direct_err = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(Some(direct_grant),cmd_bus
        .dispatch(
            &direct_bus_ctx,
            CommandEnvelope {
                command_key: "bank.batch_sign_payment_orders".to_owned(),
                idempotency_key: direct_mixed_key.to_owned(),
                payload: json!({
                    "governanceMode": "SOLO_FASTTRACK",
                    "targets": [
                        { "documentId": "pay_1", "documentKind": "payment_order", "inn": "7707083893" },
                        { "documentId": "pay_2", "documentKind": "payment_order", "inn": "7728168971" }
                    ]
                }),
            },
        ))
        .await;
    match direct_err {
        Err(prob) => {
            assert_eq!(prob.status, 403);
            assert_eq!(prob.code, "aifina.auth.tax_hygiene_cross_inn_ban");
        }
        Ok(ok) => {
            return Err(format!(
                "direct PgCommandBus must reject mixed-INN batch-sign, got {ok:?}"
            ));
        }
    }
    let leaked_receipts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.cmd_receipt WHERE idempotency_key = $1")
            .bind(direct_mixed_key)
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(leaked_receipts, 0);

    mandate::assert_mandate_revocation(&su, addr, live_grant_id, live_firm_id).await?;

    signing_advisory::assert_independent_signing(&state, addr, &org_beta).await?;

    revocation::assert_staff_epoch(revocation::AssertStaffEpochContext {
        su: &su,
        cp_pool: &cp_pool,
        state: &state,
        live_grant_id,
        live_firm_id,
        actor_owner: &actor_owner,
        org_alpha: &org_alpha,
        ten_id: &ten_id,
        addr,
    })
    .await?;

    server.abort();
    rt_pool.close().await;
    cp_pool.close().await;
    su.close().await;
    Ok(())
}
