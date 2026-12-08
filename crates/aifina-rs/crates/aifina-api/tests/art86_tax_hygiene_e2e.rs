//! End-to-end live PG 19 + Axum 0.8 suite for 8-GUC `RlsPrologue8Guc` propagation and
//! Art. 86 NK RF Tax Hygiene (`SOD-08` cross-INN ban, L0 MChD 003 gateway,
//! `ClientDirectEgressPolicy`, and `TaxHygieneAdvisorySignal`) (`P2.2 §4.2`).

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Instant;

use aifina_api::{
    ApiConfig, ApiState, BearerSession, PartnerSessionBinding, build_router,
    build_validated_8guc_prologue,
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_ci::pg19_odyssey::IsolatedPg19WithOdyssey;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_ports::{CommandBus, CommandEnvelope, HumanActorProof, SemanticQuery};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket, PgCommandBus, PgSemanticQuery,
    PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind, PoolFactoryConfig, PoolProfile,
    TenantPodRepo, apply_control_plane_migrations,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{HeaderMap, Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

async fn connect_raw(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

async fn bootstrap_pg19(pg: &IsolatedPg19WithOdyssey) -> Result<PgPool, String> {
    let su = connect_raw(&pg.direct_dsn("postgres", &pg.super_pw)).await?;
    sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("cluster init: {e}"))?;
    sqlx::raw_sql(
        "ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw'; \
         ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw'; \
         ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw'; \
         ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
         ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';",
    )
    .execute(&su)
    .await
    .map_err(|e| format!("role passwords: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0002: {e}"))?;
    apply_control_plane_migrations(&su)
        .await
        .map_err(|e| format!("cp: {e}"))?;
    // Fresh generated 0003 DDL runs BEFORE DATA_PLANE_IDEMPOTENCY_DDL_SQL!
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0003: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("dp idemp: {e}"))?;
    Ok(su)
}

async fn seed_art86_fixtures(
    su: &PgPool,
    ten_id: &str,
    org_alpha: &str,
    org_beta: &str,
    actor_owner: &str,
    live_firm_id: &str,
    live_grant_id: &str,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(su)
    .await
    .map_err(|e| format!("seed ref_currency: {e}"))?;

    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES \
         ($1, 1000, 'Org Alpha', 'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}'), \
         ($2, 1000, 'Org Beta',  'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(org_alpha)
    .bind(org_beta)
    .bind(ten_id)
    .execute(su)
    .await
    .map_err(|e| format!("seed core_organization: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) \
         VALUES ($1, $2, 'Tenant Alpha', 'PRO') ON CONFLICT (id) DO NOTHING",
    )
    .bind(ten_id)
    .bind(actor_owner)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_tenant_account: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog \
         (pod_id, tier_kind, region_code, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status) \
         VALUES ('pod_art86', 'SHARED_POD', 'ru-msk', 'postgres://odyssey/rw', 'postgres://odyssey/ro', 'vault://mig', 4000, 'ONLINE_ACCEPTING') \
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_pod_catalog: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, placement_epoch, freeze_state) \
         VALUES ($1, $2, 'pod_art86', 'aifina_api_p22', 1, 'ACTIVE') ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_alpha)
    .bind(ten_id)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_tenant_placement: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_firm (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status) \
         VALUES ($1, $2, 'partner-art86', 'Partner Art86', 1, 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(live_firm_id)
    .bind(actor_owner)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_partner_firm: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_staff (id, partner_firm_id, identity_id, conveyor_role, assignment_epoch, status) \
         VALUES ('stf_01J00000000000000000001101', $1, $2, 'LEAD_ACCOUNTANT', 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(live_firm_id)
    .bind(actor_owner)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_partner_staff: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_grant \
         (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, mchd_registry_guid, engagement_epoch, staff_epoch_snapshot, status) \
         VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', '550e8400-e29b-41d4-a716-446655440000', 1, 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(live_grant_id)
    .bind(live_firm_id)
    .bind(ten_id)
    .bind(org_alpha)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_partner_client_grant: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_pool_assignment \
         (id, partner_firm_id, staff_id, pool_code, client_org_id, conveyor_role, assignment_epoch, engagement_epoch, is_active) \
         VALUES ('pas_01J00000000000000000001101', $1, 'stf_01J00000000000000000001101', 'art86', $2, 'LEAD_ACCOUNTANT', 1, 1, TRUE) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(live_firm_id)
    .bind(org_alpha)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_partner_pool_assignment: {e}"))?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn http_call_with_headers(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    idemp_key: Option<&str>,
    human_proof: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, HeaderMap, String, Value), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let raw_bytes = body
        .map(|v| serde_json::to_vec(&v).unwrap_or_default())
        .unwrap_or_default();
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", addr.to_string())
        .header("Authorization", format!("Bearer {bearer}"))
        .header("Content-Type", "application/json");
    if let Some(ik) = idemp_key {
        builder = builder.header("Idempotency-Key", ik);
    }
    if let Some(hp) = human_proof {
        builder = builder.header("X-Human-Actor-Proof", hp);
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Full::new(Bytes::from(raw_bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let text = String::from_utf8(bytes.to_vec()).map_err(|e| e.to_string())?;
    let parsed = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}));
    Ok((status, resp_headers, text, parsed))
}

async fn http_call(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    idemp_key: Option<&str>,
    human_proof: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, String, Value), String> {
    let (st, _hdrs, text, val) = http_call_with_headers(
        addr,
        method,
        path,
        bearer,
        idemp_key,
        human_proof,
        &[],
        body,
    )
    .await?;
    Ok((st, text, val))
}

#[tokio::test]
async fn art86_tax_hygiene_and_8guc_live_e2e() -> Result<(), String> {
    let pg = IsolatedPg19WithOdyssey::start("aifina_api_p22", "aifina_api_su_pw", "aifina_rt_pw")?;
    let su = bootstrap_pg19(&pg).await?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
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

    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.direct_dsn("aifina_runtime", "aifina_rt_pw"),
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
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 3,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: rt_pool.clone(),
        ro_pool: rt_pool.clone(),
    });
    router_pg.seed_l1_route(PodRoute {
        org_id: org_beta.to_string(),
        pod_id: "pod_art86".to_owned(),
        db_name: "aifina_api_p22".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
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
    state.register_bearer_session(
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
    state.register_bearer_session(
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
    state.register_bearer_session(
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
        actor_user_id: actor_beta,
        session_id: session_beta,
        issued_at_epoch_seconds: 1_765_000_000,
        max_age_seconds: 300,
    });

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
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
    };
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
    };
    let direct_mixed_key = "direct_bus_cross_inn_0123456789a";
    let direct_err = cmd_bus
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
        )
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

    // 3. Live Control Plane `aifina_cp.cp_partner_client_grant` L0 MChD 003 enforcement + live revocation.
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_client_grant \
         SET status = 'ACTIVE', mchd_registry_guid = NULL WHERE id = $1",
    )
    .bind(live_grant_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_no_mchd, raw_no_mchd, val_no_mchd) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_owner_solo",
        Some("art86_l0_no_mchd_0123456789abcde"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "partner_l0_gateway",
            "partnerFirmId": live_firm_id
        })),
    )
    .await?;
    assert_eq!(st_no_mchd, StatusCode::FORBIDDEN);
    assert_eq!(
        val_no_mchd["code"].as_str(),
        Some("aifina.auth.mchd_required")
    );
    let recanon_mchd = canonicalize_jcs_string(&val_no_mchd).map_err(|e| e.to_string())?;
    assert_eq!(raw_no_mchd, recanon_mchd);

    // Populate active MChD 003 in Control Plane DB -> fresh server IMMEDIATELY authorizes (201 Created).
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_client_grant \
         SET status = 'ACTIVE', mchd_registry_guid = '550e8400-e29b-41d4-a716-446655440000' \
         WHERE id = $1",
    )
    .bind(live_grant_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_mchd_ok, _, val_mchd_ok) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_chief_solo",
        Some("art86_l0_with_mchd_0123456789abc"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "partner_l0_gateway",
            "partnerFirmId": live_firm_id
        })),
    )
    .await?;
    assert_eq!(
        st_mchd_ok,
        StatusCode::CREATED,
        "fresh server must authorize active DB cp_partner_client_grant: {val_mchd_ok}"
    );

    // Revoke grant in Control Plane DB -> IMMEDIATELY denied with 403 `aifina.auth.mchd_required`.
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_client_grant \
         SET status = 'TERMINATED_BY_CLIENT_HANDOVER' WHERE id = $1",
    )
    .bind(live_grant_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_revoked, _, val_revoked) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_owner_solo",
        Some("art86_l0_revoked_0123456789abcde"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "partner_l0_gateway",
            "partnerFirmId": live_firm_id
        })),
    )
    .await?;
    assert_eq!(st_revoked, StatusCode::FORBIDDEN);
    assert_eq!(
        val_revoked["code"].as_str(),
        Some("aifina.auth.mchd_required")
    );

    // 4. ClientDirectEgressPolicy blocks routing independent entity through foreign corporate tunnel.
    let (st_foreign_tun, _, val_foreign_tun) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_owner_solo",
        Some("art86_foreign_tunnel_0123456789a"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "shared_corporate_tunnel",
            "tunnelOwnerEntityId": org_beta.as_str()
        })),
    )
    .await?;
    assert_eq!(st_foreign_tun, StatusCode::FORBIDDEN);
    assert_eq!(
        val_foreign_tun["code"].as_str(),
        Some("aifina.auth.tax_hygiene_cross_inn_ban")
    );

    // 5. LIVE HTTP signing records treasurer fingerprint and emits `TaxHygieneAdvisorySignal`
    //    automatically on the 2nd independent-entity signature.
    let shared_fp = "ip:198.51.100.42|dev:fp_live_treasurer_01";
    let (st_s1, hdrs_s1, _, val_s1) = http_call_with_headers(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        "tok_owner_solo",
        Some("art86_live_sign_alpha_0123456789"),
        Some("hproof_owner_valid_001"),
        &[("X-Client-Fingerprint", shared_fp)],
        Some(json!({
            "governanceMode": "SOLO_FASTTRACK",
            "targets": [
                { "documentId": "pay_1", "documentKind": "payment_order", "inn": "7707083893" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_s1, StatusCode::CREATED, "alpha sign failed: {val_s1}");
    assert!(hdrs_s1.get("X-Tax-Hygiene-Advisory").is_none());

    let (st_s2, hdrs_s2, _, val_s2) = http_call_with_headers(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        "tok_beta_owner",
        Some("art86_live_sign_beta_0123456789a"),
        Some("hproof_beta_valid_001"),
        &[("X-Client-Fingerprint", shared_fp)],
        Some(json!({
            "governanceMode": "SOLO_FASTTRACK",
            "targets": [
                { "documentId": "pay_b1", "documentKind": "payment_order", "inn": "7728168971" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_s2, StatusCode::CREATED, "beta sign failed: {val_s2}");
    assert_eq!(
        hdrs_s2
            .get("X-Tax-Hygiene-Advisory")
            .and_then(|v| v.to_str().ok()),
        Some("aifina.tax_hygiene.treasurer_ip_overlap"),
        "live HTTP signing across two independent entities from same device must emit owner advisory header"
    );
    let advisories = state.tax_hygiene_advisories();
    assert!(
        advisories.iter().any(
            |s| s.signal_code == "aifina.tax_hygiene.treasurer_ip_overlap"
                && s.overlapping_inns.len() == 2
        ),
        "live HTTP signing must record TaxHygieneAdvisorySignal in ApiState: {advisories:?}"
    );

    // 6. Live HTTP rejects stale partner session immediately (< 1s) when staff_epoch is bumped in `aifina_cp`.
    sqlx::query("UPDATE aifina_cp.cp_partner_client_grant SET status = 'ACTIVE' WHERE id = $1")
        .bind(live_grant_id)
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    let epochs = TenantPodRepo::get_partner_session_epochs(
        &cp_pool,
        live_firm_id,
        actor_owner.as_str(),
        org_alpha.as_str(),
    )
    .await
    .map_err(|e| e.to_string())?
    .ok_or("missing partner binding")?;
    state.register_bearer_session(
        "tok_partner_staff_rev_live",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: actor_owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: u64::try_from(epochs.staff_epoch).map_err(|e| e.to_string())?,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    state.register_partner_session_binding(
        "tok_partner_staff_rev_live",
        PartnerSessionBinding {
            partner_firm_id: live_firm_id.to_owned(),
            assignment_epoch: epochs.assignment_epoch,
            engagement_epoch: epochs.engagement_epoch,
            lane_role: Some(aifina_partners::conveyor::ConveyorRole::LeadAccountant),
        },
    );
    let (st_partner_ok, _, body_partner_ok) = http_call(
        addr,
        Method::GET,
        "/api/v1/org/current",
        "tok_partner_staff_rev_live",
        None,
        None,
        None,
    )
    .await?;
    assert_eq!(st_partner_ok, StatusCode::OK, "{body_partner_ok}");

    let t_bump = Instant::now();
    let next = TenantPodRepo::bump_partner_staff_epoch(&cp_pool, live_firm_id, epochs.staff_epoch)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(next, epochs.staff_epoch + 1);
    let (st_partner_revoked, _, val_partner_revoked) = http_call(
        addr,
        Method::GET,
        "/api/v1/org/current",
        "tok_partner_staff_rev_live",
        None,
        None,
        None,
    )
    .await?;
    assert!(t_bump.elapsed().as_millis() < 1_000);
    assert_eq!(st_partner_revoked, StatusCode::FORBIDDEN);
    assert_eq!(
        val_partner_revoked["code"].as_str(),
        Some("aifina.auth.partner_staff_revoked")
    );

    server.abort();
    rt_pool.close().await;
    cp_pool.close().await;
    su.close().await;
    Ok(())
}
