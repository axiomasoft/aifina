//! End-to-end live PG 19 + Axum 0.8 + WS test for `P2.7` partner conveyor,
//! instant `< 1s` `staff_epoch` revocation, zero-fan-out `cp_partner_client_radar`,
//! `SOD-08` cross-INN ban, 1-click `Client Handover`, and `DTCG oklch` white-label theme.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Instant;

use aifina_api::{ApiConfig, ApiState, BearerSession, PartnerSessionBinding, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_ci::pg19_odyssey::IsolatedPg19WithOdyssey;
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId, canonicalize_jcs_string};
use aifina_licensing::{
    AxlicIssuerService, FundingMode, PlaneCQuotasV1, TarifflerSignedSnapshotV1,
    TarifflerSnapshotPayloadV1, TrustedKeyRing,
};
use aifina_partners::PartnerError;
use aifina_partners::client_handover::{DurableHandoverRecord, HandoverTarifflerSnapshotProvider};
use aifina_partners::radar_projector::{
    OrgRadarSignalV1, PartnerRadarRepository, PrecloseLight, RadarUpsertOutcome,
};
use aifina_ports::{BoxFuture, HumanActorProof};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket, PgCommandBus, PgPartnerRadarRepository,
    PgSemanticQuery, PlacementRouter, PoolFactoryConfig, PoolProfile,
    apply_control_plane_migrations, apply_data_plane_p23_migrations,
};
use ed25519_dalek::SigningKey;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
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

async fn bootstrap_pg19(pg: &IsolatedPg19WithOdyssey) -> Result<(PgPool, PgPool), String> {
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

    for (label, sql) in [
        ("0002_rls", PG19_8GUC_AND_PAIRED_RLS_DDL_SQL),
        ("0003_sdk", PG19_SDK_BASELINE_TABLES_RLS_SQL),
        ("0002_dp_idemp", DATA_PLANE_IDEMPOTENCY_DDL_SQL),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| format!("{label}: {e}"))?;
    }

    apply_control_plane_migrations(&su)
        .await
        .map_err(|e| format!("cp migrations: {e}"))?;
    apply_data_plane_p23_migrations(&su)
        .await
        .map_err(|e| format!("dp migrations: {e}"))?;

    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| format!("cp_pool: {e}"))?;

    Ok((su, cp_pool))
}

struct E2eSnapshotProvider(TarifflerSignedSnapshotV1);
impl HandoverTarifflerSnapshotProvider for E2eSnapshotProvider {
    fn snapshot_for_handover<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<TarifflerSignedSnapshotV1, PartnerError>> {
        Box::pin(async move { Ok(self.0.clone()) })
    }
}

async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    idemp: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let payload_bytes = match body {
        Some(v) => Bytes::from(canonicalize_jcs_string(&v).map_err(|e| e.to_string())?),
        None => Bytes::new(),
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", "127.0.0.1")
        .header("Authorization", format!("Bearer {bearer}"));
    if !payload_bytes.is_empty() {
        builder = builder.header("Content-Type", "application/json");
    }
    if let Some(k) = idemp {
        builder = builder.header("Idempotency-Key", k);
    }
    builder = builder.header("X-Human-Actor-Proof", "hap-e2e-owner-1");
    let req = builder
        .body(Full::new(payload_bytes))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let raw = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let json: Value = serde_json::from_slice(&raw)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw).to_string() }));
    Ok((status, json))
}

#[tokio::test]
async fn partner_routes_live_pg19_e2e_radar_revoke_ws_handover_theme_and_sod08()
-> Result<(), String> {
    let pg = IsolatedPg19WithOdyssey::start("postgres", "postgres_su_pw", "aifina_rt_pw")?;
    let (su, cp_pool) = bootstrap_pg19(&pg).await?;

    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.odyssey_runtime_dsn(),
        profile: PoolProfile::HttpOltp,
        max_connections: 16,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| format!("rw_pool: {e}"))?;

    let placement_router = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
    placement_router.register_pod_pools("pod_01", rw_pool.clone(), rw_pool.clone());

    let firm_id = "prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0";
    let staff_id = "pst_01J9Z8K4M2N6P8Q0R2S4T6V8W1";
    let staff_identity = "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W2";
    let owner_identity = "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W9";
    let tenant_id = "ten_01J9Z8K4M2N6P8Q0R2S4T6V8W0";
    let acc_id = "acc_01J9Z8K4M2N6P8Q0R2S4T6V8W0";
    let org_id = "org_01J9Z8K4M2N6P8Q0R2S4T6V8W3";
    let grant_id = "grt_01J9Z8K4M2N6P8Q0R2S4T6V8W4";
    let pool_assign_id = "pas_01J9Z8K4M2N6P8Q0R2S4T6V8W5";

    // Seed CP entities
    sqlx::query("INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, region_code, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status) VALUES ('pod_01', 'SHARED_POD', 'ru-msk', 'postgres://127.0.0.1', 'postgres://127.0.0.1', 'postgres://127.0.0.1', 500, 'ONLINE_ACCEPTING') ON CONFLICT DO NOTHING")
        .execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) VALUES ($1, $2, 'E2E Account', 'PRO') ON CONFLICT DO NOTHING")
        .bind(acc_id).bind(owner_identity).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, placement_epoch, freeze_state) VALUES ($1, $2, 'pod_01', 'postgres', 1, 1, 'ACTIVE') ON CONFLICT DO NOTHING")
        .bind(org_id).bind(acc_id).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO aifina_cp.cp_partner_firm (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status) VALUES ($1, $2, 'e2e-firm', 'E2E Firm', 1, 1, 'ACTIVE')")
        .bind(firm_id).bind(owner_identity).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO aifina_cp.cp_partner_staff (id, partner_firm_id, identity_id, conveyor_role, assignment_epoch, status) VALUES ($1, $2, $3, 'PRIMARY_DOCS_OPERATOR', 1, 'ACTIVE')")
        .bind(staff_id).bind(firm_id).bind(staff_identity).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO aifina_cp.cp_partner_client_grant (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, mchd_registry_guid, engagement_epoch, status) VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 'mchd-003-e2e', 1, 'ACTIVE')")
        .bind(grant_id).bind(firm_id).bind(acc_id).bind(org_id).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO aifina_cp.cp_partner_pool_assignment (id, partner_firm_id, staff_id, pool_code, client_org_id, conveyor_role, assignment_epoch, engagement_epoch, is_active) VALUES ($1, $2, $3, 'POOL_A', $4, 'PRIMARY_DOCS_OPERATOR', 1, 1, TRUE)")
        .bind(pool_assign_id).bind(firm_id).bind(staff_id).bind(org_id).execute(&su).await.map_err(|e| e.to_string())?;

    // Seed Pod ref_currency + core_organization + agt_autonomy_grants & partner_confirmation_tokens
    sqlx::query("INSERT INTO public.ref_currency (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) ON CONFLICT (code) DO NOTHING")
        .execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO public.core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) VALUES ($1, 1000, 'Alpha LLC', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}') ON CONFLICT (id) DO NOTHING")
        .bind(org_id).bind(acc_id).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO public.sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at) VALUES ($1, 1, FALSE, FALSE, TRUE, 1000) ON CONFLICT (org_id) DO NOTHING")
        .bind(org_id).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO public.sys_runtime_lineage (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at) VALUES ($1, 'lin_e2e_1', 'lin_e2e_1', 1, 0, '0', FALSE, 'CLEAN', 1000) ON CONFLICT (org_id) DO NOTHING")
        .bind(org_id).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query(
        "SELECT set_config('axioma.tenant_id', $1, false), set_config('axioma.org_id', $2, false)",
    )
    .bind(tenant_id)
    .bind(org_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO public.agt_autonomy_grants (id, tenant_id, org_id, issuer_identity_id, issuer_engagement_id, engagement_epoch, status) VALUES ('agt_01J9Z8K4M2N6P8Q0R2S4T6V8W0', $1, $2, $3, $4, 1, 'ACTIVE')")
        .bind(tenant_id).bind(org_id).bind(staff_identity).bind(grant_id).execute(&su).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO public.partner_confirmation_tokens (token_id, tenant_id, org_id, engagement_epoch, status) VALUES ('tok_inflight_1', $1, $2, 1, 'PREPARED')")
        .bind(tenant_id).bind(org_id).execute(&su).await.map_err(|e| e.to_string())?;

    // Project radar signal (and verify stale/duplicate signal is ignored)
    let radar_repo = PgPartnerRadarRepository::new(cp_pool.clone());
    let sig_v2 = OrgRadarSignalV1 {
        partner_firm_id: firm_id.to_owned(),
        org_id: org_id.to_owned(),
        org_display_name: "Alpha LLC".to_owned(),
        tax_regime_code: "USN_20M".to_owned(),
        source_hlc: "hlc_0002".to_owned(),
        signal_seq: 2,
        ens_free_saldo_minor: 50_000_000,
        fns_demand_min_workdays: Some(6),
        bank_statement_lag_days: 1,
        unposted_edo_ocr_count: 3,
        payroll_next_ens_due_on: Some("2026-12-28".to_owned()),
        usn_20m_threshold_bps: 3100,
        month_close_step: 4,
        preclose_light: PrecloseLight::Green,
        mtd_uho_count: 5,
        urgency_score: 42,
    };
    assert_eq!(
        radar_repo
            .upsert_signal(&sig_v2)
            .await
            .map_err(|e| e.to_string())?,
        RadarUpsertOutcome::Applied
    );
    let mut sig_stale = sig_v2.clone();
    sig_stale.source_hlc = "hlc_0001".to_owned();
    sig_stale.signal_seq = 1;
    assert_eq!(
        radar_repo
            .upsert_signal(&sig_stale)
            .await
            .map_err(|e| e.to_string())?,
        RadarUpsertOutcome::IgnoredStaleOrInactive
    );

    // Build Axum ApiState with real PG CommandBus + SemanticQuery + AxlicIssuerService
    let issuer_sk = SigningKey::from_bytes(&[0x55u8; 32]);
    let trf_sk = SigningKey::from_bytes(&[0x44u8; 32]);
    let mut trf_ring = TrustedKeyRing::empty();
    trf_ring.insert("trf-e2e-2026", trf_sk.verifying_key());
    let axlic_issuer = Arc::new(AxlicIssuerService::new(
        "axioma-lic-ed25519-2026-q4",
        issuer_sk,
        trf_ring,
    ));
    let snapshot = AxlicIssuerService::sign_tariffler_snapshot(
        "trf-e2e-2026",
        &trf_sk,
        TarifflerSnapshotPayloadV1 {
            schema: "entitlement.snapshot.v1".to_owned(),
            account_id: acc_id.to_owned(),
            assignment_revision_id: "trf_rev_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            policy_epoch: 1,
            funding_mode: FundingMode::SelfPay,
            active_slots: BTreeSet::from(["app:accounting".to_owned()]),
            slot_paid_through: Some(BTreeMap::from([(
                "app:accounting".to_owned(),
                "2027-12".to_owned(),
            )])),
            airgap_local_ai_ed25519_pub: None,
            quotas: PlaneCQuotasV1 {
                max_active_orgs: 1,
                max_concurrent_seats: 25,
                max_storage_bytes: "1073741824".to_owned(),
                monthly_ai_credits_minor: "100000".to_owned(),
            },
        },
    )
    .map_err(|e| e.to_string())?;

    let admission = Arc::new(PerOrgTokenBucket::new());
    let command_bus = Arc::new(PgCommandBus::new(
        Arc::clone(&placement_router),
        Arc::clone(&admission),
    ));
    let semantic_query = Arc::new(PgSemanticQuery::new(Arc::clone(&placement_router)));
    let mut state = ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&placement_router),
        admission,
        command_bus,
        semantic_query,
        CancellationToken::new(),
    );
    state.axlic_issuer = Some(axlic_issuer);
    state.partner_handover_snapshot_provider = Some(Arc::new(E2eSnapshotProvider(snapshot)));
    let state = Arc::new(state);
    let parsed_org = OrgId::parse(org_id).map_err(|e| e.to_string())?;
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_e2e_staff".to_owned(),
                org_id: parsed_org.clone(),
                user_id: staff_identity.to_owned(),
                role_id: "builtin.owner".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "p27_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_e2e_owner".to_owned(),
                org_id: parsed_org.clone(),
                user_id: owner_identity.to_owned(),
                role_id: "builtin.owner".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "p27_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    state.register_human_actor_proof(HumanActorProof {
        proof_token: "hap-e2e-owner-1".to_owned(),
        actor_user_id: ActorId::parse(owner_identity).map_err(|e| e.to_string())?,
        session_id: SessionId::parse("ses_01J9Z8K4M2N6P8Q0R2S4T6V8W2")
            .map_err(|e| e.to_string())?,
        issued_at_epoch_seconds: jiff::Timestamp::now().as_second(),
        max_age_seconds: 300,
    });

    let staff_tok = "tok-staff-e2e";
    let owner_tok = "tok-owner-e2e";
    state.register_bearer_session(
        staff_tok,
        BearerSession {
            tenant_id: TenantId::parse(tenant_id).map_err(|e| e.to_string())?,
            org_id: OrgId::parse(org_id).map_err(|e| e.to_string())?,
            actor_id: ActorId::parse(staff_identity).map_err(|e| e.to_string())?,
            actor_kind: ActorKind::Human,
            session_id: SessionId::parse("ses_01J9Z8K4M2N6P8Q0R2S4T6V8W1")
                .map_err(|e| e.to_string())?,
            active_role_id: "builtin.owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    state.register_partner_session_binding(
        staff_tok,
        PartnerSessionBinding {
            partner_firm_id: firm_id.to_owned(),
            assignment_epoch: 1,
            engagement_epoch: 1,
        },
    );
    state.register_bearer_session(
        owner_tok,
        BearerSession {
            tenant_id: TenantId::parse(tenant_id).map_err(|e| e.to_string())?,
            org_id: OrgId::parse(org_id).map_err(|e| e.to_string())?,
            actor_id: ActorId::parse(owner_identity).map_err(|e| e.to_string())?,
            actor_kind: ActorKind::Human,
            session_id: SessionId::parse("ses_01J9Z8K4M2N6P8Q0R2S4T6V8W2")
                .map_err(|e| e.to_string())?,
            active_role_id: "builtin.owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Radar GET limit=501 normalized to 500
    let (st_radar, val_radar) = send_http(
        addr,
        Method::GET,
        "/api/v1/partner/radar?limit=501",
        staff_tok,
        None,
        None,
    )
    .await?;
    assert_eq!(st_radar, StatusCode::OK, "radar resp: {val_radar}");
    assert_eq!(val_radar["limit"], 500);
    assert_eq!(val_radar["count"], 1);

    // 2. PUT & GET whitelabel theme (#E60000 adapted, red_storno immutable)
    let (st_put, val_put) = send_http(
        addr,
        Method::PUT,
        "/api/v1/partner/whitelabel/theme",
        owner_tok,
        Some("idem-partner-theme-0001"),
        Some(json!({ "partnerFirmId": firm_id, "brandName": "Crimson", "primaryHex": "#E60000" })),
    )
    .await?;
    assert_eq!(st_put, StatusCode::OK, "put theme: {val_put}");
    assert_eq!(val_put["hueAdaptedForRedStornoSafety"], true);

    let (st_get_theme, val_get_theme) = send_http(
        addr,
        Method::GET,
        &format!("/api/v1/partner/whitelabel/theme?partnerFirmId={firm_id}&orgId={org_id}"),
        owner_tok,
        None,
        None,
    )
    .await?;
    assert_eq!(st_get_theme, StatusCode::OK);
    assert_eq!(
        val_get_theme["tokens"]["ax"]["color"]["accounting"]["red_storno"]["$value"]["css"],
        "oklch(0.5500 0.2200 27.00)"
    );

    // 3. SOD-08 cross-INN batch sign -> 403 aifina.auth.tax_hygiene_cross_inn_ban
    let (st_sod, val_sod) = send_http(
        addr,
        Method::POST,
        "/api/v1/partner/tax/batch-sign",
        owner_tok,
        Some("idem-partner-sod-00001"),
        Some(json!({
            "items": [
                { "orgId": org_id, "inn": "7707083893", "mchdGuid": "m1" },
                { "orgId": "org_01J9Z8K4M2N6P8Q0R2S4T6V8W9", "inn": "7702070139", "mchdGuid": "m2" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_sod, StatusCode::FORBIDDEN);
    assert_eq!(val_sod["code"], "aifina.auth.tax_hygiene_cross_inn_ban");

    // 4. Open WS for staff, then revoke-instant -> WS closes 4001 & HTTP returns 403 < 1000ms
    let (st_tkt, val_tkt) = send_http(
        addr,
        Method::POST,
        "/api/v1/personas/ws-ticket",
        staff_tok,
        Some("idem-partner-ws-000001"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_tkt, StatusCode::CREATED, "ws ticket: {val_tkt}");
    let ticket = val_tkt["data"]["ticket"].as_str().ok_or("missing ticket")?;
    let mut ws_req = format!("ws://{addr}/ws/v1/intents")
        .into_client_request()
        .map_err(|e| e.to_string())?;
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&format!("aifina.intents.v1, ticket.{ticket}"))
            .map_err(|e| e.to_string())?,
    );
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .map_err(|e| e.to_string())?;

    let t_rev = Instant::now();
    let (st_rev, val_rev) = send_http(
        addr,
        Method::POST,
        &format!("/api/v1/partner/staff/{staff_id}/revoke-instant"),
        owner_tok,
        Some("idem-partner-rev-00001"),
        Some(json!({ "partnerFirmId": firm_id, "reason": "TERMINATED" })),
    )
    .await?;
    assert_eq!(st_rev, StatusCode::OK, "revoke: {val_rev}");
    assert_eq!(val_rev["newStaffEpoch"], 2);

    // WS must receive Close(4001) promptly
    let ws_frame = tokio::time::timeout(std::time::Duration::from_millis(900), ws_stream.next())
        .await
        .map_err(|_| "WS close timed out (>900ms)".to_owned())?;
    match ws_frame {
        Some(Ok(WsMessage::Close(Some(cf)))) => {
            assert_eq!(u16::from(cf.code), 4001);
        }
        other => return Err(format!("expected WS Close(4001), got {other:?}")),
    }
    let _ = ws_stream.send(WsMessage::Close(None)).await;

    // Subsequent staff HTTP request must fail 403 aifina.auth.partner_staff_revoked in < 1000ms
    let (st_after, val_after) = send_http(
        addr,
        Method::GET,
        "/api/v1/partner/radar",
        staff_tok,
        None,
        None,
    )
    .await?;
    assert!(t_rev.elapsed().as_millis() < 1000);
    assert_eq!(st_after, StatusCode::FORBIDDEN);
    assert_eq!(val_after["code"], "aifina.auth.partner_staff_revoked");

    // 5. Client Handover (Owner + isVerifiedEio: true)
    let (st_hnd, val_hnd) = send_http(
        addr,
        Method::POST,
        &format!("/api/v1/partner/clients/{org_id}/handover"),
        owner_tok,
        Some("idem-partner-hnd-00001"),
        Some(json!({ "isVerifiedEio": true })),
    )
    .await?;
    assert_eq!(st_hnd, StatusCode::OK, "handover: {val_hnd}");
    assert_eq!(val_hnd["newEngagementEpoch"], 2);
    assert_eq!(val_hnd["mchdTaskStatus"], "MCHD_REVOKE_PENDING");
    assert_eq!(val_hnd["directAxlicMode"], "GRACE_FULL");

    let agt_status: String = sqlx::query(
        "SELECT status FROM public.agt_autonomy_grants WHERE id = 'agt_01J9Z8K4M2N6P8Q0R2S4T6V8W0'",
    )
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?
    .get("status");
    assert_eq!(agt_status, "REVOKED");

    let tok_status: String = sqlx::query(
        "SELECT status FROM public.partner_confirmation_tokens WHERE token_id = 'tok_inflight_1'",
    )
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?
    .get("status");
    assert_eq!(tok_status, "INVALIDATED");

    Ok(())
}
