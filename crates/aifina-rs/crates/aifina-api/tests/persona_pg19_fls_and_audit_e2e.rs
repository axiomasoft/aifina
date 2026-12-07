//! Live PostgreSQL 19 + Axum 0.8 E2E suite for P2.4:
//! - 8-GUC transaction context propagation (`app.active_persona`, `app.read_sensitive`) after
//!   `POST /api/v1/personas/activate` + pooled connection reuse isolation across turns.
//! - Live PG19 `fin_journal_entry` / `fin_journal_line` dual-leg `is_sensitive` FLS,
//!   `OverlaySandbox` parity, `ERR_SENSITIVE_SCOPE_DENIED` on sensitive drill-down.
//! - Fail-closed `AuditRead` (`Δ1`): injected `authz_read_audit` insert failure AND commit failure
//!   through live `GET /api/v1/reports/fls-ledger` and `GET /api/v1/reports/export/stream` returning
//!   RFC 9457 `ProblemDetails` with ZERO protected bytes and ZERO committed audit rows.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_ci::rls_mutation_suite::IsolatedPg19WithOdyssey;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_ports::{CommandBus, CommandEnvelope, HumanActorProof, SemanticQuery};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket, PgCommandBus, PgSemanticQuery,
    PgStoreError, PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind, PoolFactoryConfig,
    PoolProfile, TenantPrologueCtx, TenantTx, TenantTxPrologue, apply_control_plane_migrations,
    bump_authz_rules_version_in_tx, read_current_8guc_context,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

async fn connect_raw(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(6)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

async fn bootstrap_pg19(pg: &IsolatedPg19WithOdyssey) -> Result<PgPool, String> {
    let su = connect_raw(&pg.direct_dsn("postgres", &pg.super_pw)).await?;
    let pws = "ALTER ROLE aifina_migrator WITH PASSWORD 'aifina_mig_pw'; \
               ALTER ROLE aifina_runtime WITH PASSWORD 'aifina_rt_pw'; \
               ALTER ROLE aifina_worker WITH PASSWORD 'aifina_wrk_pw'; \
               ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
               ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";
    for ddl in [CLUSTER_INIT_SQL, pws, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;
    }
    apply_control_plane_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
    for ddl in [
        PG19_SDK_BASELINE_TABLES_RLS_SQL,
        DATA_PLANE_IDEMPOTENCY_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(su)
}

async fn http_call(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, String, Value), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let bytes = match body {
        Some(v) => canonicalize_jcs_string(&v)
            .map_err(|e| e.to_string())?
            .into_bytes(),
        None => Vec::new(),
    };
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    if !bytes.is_empty() {
        b = b.header("Content-Type", "application/json");
    }
    let req = b
        .body(Full::new(Bytes::from(bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let raw = String::from_utf8_lossy(&collected).to_string();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    Ok((status, raw, parsed))
}

#[tokio::test]
async fn live_pg19_8guc_switch_fls_dual_leg_and_audit_read_delta1_rollback() -> Result<(), String> {
    let pg = IsolatedPg19WithOdyssey::start("aifina_api_p24", "aifina_p24_su_pw", "aifina_rt_pw")
        .map_err(|e| format!("PG19 start: {e}"))?;
    let su = bootstrap_pg19(&pg).await?;

    let ten_id = TenantId::parse("ten_01J00000000000000000000077").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000077").map_err(|e| e.to_string())?;
    let actor_owner =
        ActorId::parse("usr_01J00000000000000000000071").map_err(|e| e.to_string())?;
    let actor_aud = ActorId::parse("usr_01J00000000000000000000072").map_err(|e| e.to_string())?;
    let ses_owner =
        SessionId::parse("ses_01J00000000000000000000071").map_err(|e| e.to_string())?;
    let ses_aud = SessionId::parse("ses_01J00000000000000000000072").map_err(|e| e.to_string())?;
    let org_s = org_id.to_string();

    let seed_sql = format!(
        "INSERT INTO public.ref_currency
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
         ON CONFLICT (code) DO NOTHING;
         INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ('{org_s}', 1000, 'Org P2.4', 'RU', 'RUB', 'LEGAL_ENTITY', '{ten_id}', 1, 'ACTIVE', '{{}}')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.core_membership (id, org_id, created_at, user_id, role, last_active_persona)
         VALUES ('mem_01J00000000000000000000071', '{org_s}', 1000, '{actor_owner}', 'owner', 'owner'),
                ('mem_01J00000000000000000000072', '{org_s}', 1000, '{actor_aud}', 'external_auditor', 'external_auditor')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.fin_account (id, org_id, created_at, code, kind, currency, opened_on) VALUES
         ('acc_01J00000000000000000000026', '{org_s}', 1000, '26', 'active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000051', '{org_s}', 1000, '51', 'active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000070', '{org_s}', 1000, '70', 'passive', 'RUB', '2026-01-01')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at) VALUES
         ('acv_01J00000000000000000000026', '{org_s}', 1000, 'acc_01J00000000000000000000026', '26', 'balance', 'active', TRUE, '{{\"en\":\"26\"}}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000051', '{org_s}', 1000, 'acc_01J00000000000000000000051', '51', 'balance', 'active', TRUE, '{{\"en\":\"51\"}}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000070', '{org_s}', 1000, 'acc_01J00000000000000000000070', '70', 'balance', 'passive', TRUE, '{{\"en\":\"70\"}}', '/', '2026-01-01', 1000)
         ON CONFLICT DO NOTHING;"
    );
    sqlx::raw_sql(AssertSqlSafe(seed_sql))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

    let mut seed_tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)",
    )
    .bind(&org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency)
         VALUES
         ('jrn_01J00000000000000000000901', $1, 1000, 'jrn_01J00000000000000000000901', 'RSBU', '2026-06-15', '2026-06', 1000, 'Sensitive Payroll', 'regular', FALSE, $2, 'RUB'),
         ('jrn_01J00000000000000000000902', $1, 1000, 'jrn_01J00000000000000000000902', 'RSBU', '2026-06-15', '2026-06', 1000, 'Commercial Rent',   'regular', FALSE, $2, 'RUB'),
         ('jrn_01J00000000000000000000903', $1, 1000, 'jrn_01J00000000000000000000903', 'RSBU', '2026-06-15', '2026-06', 1000, 'Executive Bonus',   'regular', FALSE, $2, 'RUB')
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s).bind(actor_owner.as_str())
    .execute(&mut *seed_tx).await.map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.fin_journal_line
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry)
         VALUES
         ('jln_01J00000000000000000000901', $1, 1000, 'jrn_01J00000000000000000000901', 'RSBU', 1, 'debit',  'acv_01J00000000000000000000026', 500000, 'RUB', 500000, 0, FALSE, TRUE),
         ('jln_01J00000000000000000000902', $1, 1000, 'jrn_01J00000000000000000000901', 'RSBU', 2, 'credit', 'acv_01J00000000000000000000070', 500000, 'RUB', 500000, 0, FALSE, TRUE),
         ('jln_01J00000000000000000000903', $1, 1000, 'jrn_01J00000000000000000000902', 'RSBU', 1, 'debit',  'acv_01J00000000000000000000026', 120000, 'RUB', 120000, 0, FALSE, FALSE),
         ('jln_01J00000000000000000000904', $1, 1000, 'jrn_01J00000000000000000000902', 'RSBU', 2, 'credit', 'acv_01J00000000000000000000051', 120000, 'RUB', 120000, 0, FALSE, FALSE),
         ('jln_01J00000000000000000000905', $1, 1000, 'jrn_01J00000000000000000000903', 'RSBU', 1, 'debit',  'acv_01J00000000000000000000026', 900000, 'RUB', 900000, 0, FALSE, TRUE),
         ('jln_01J00000000000000000000906', $1, 1000, 'jrn_01J00000000000000000000903', 'RSBU', 2, 'credit', 'acv_01J00000000000000000000070', 900000, 'RUB', 900000, 0, FALSE, TRUE)
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s).execute(&mut *seed_tx).await.map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.fin_journal_line_classification
         (org_id, entry_id, is_executive_secret, executive_resource_id)
         VALUES ($1, 'jrn_01J00000000000000000000903', TRUE, 'pay_01J00000000000000000000999')
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by)
         VALUES
         ($1, 'jrn_01J00000000000000000000901', 1000, $2),
         ($1, 'jrn_01J00000000000000000000902', 1000, $2),
         ($1, 'jrn_01J00000000000000000000903', 1000, $2)
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    seed_tx.commit().await.map_err(|e| e.to_string())?;

    let rt_dsn = pg.direct_dsn("aifina_runtime", "aifina_rt_pw");
    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::HttpOltp,
        max_connections: 1,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn,
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 1,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools("pod_p24", rw_pool.clone(), ro_pool.clone());
    router.seed_l1_route(PodRoute {
        org_id: org_s.clone(),
        pod_id: "pod_p24".to_owned(),
        db_name: "aifina_api_p24".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: rw_pool.clone(),
        ro_pool,
    });

    let admission = Arc::new(PerOrgTokenBucket::new());
    let pg_bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router),
        Arc::clone(&admission),
    ));
    let pg_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router)));
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&router),
        admission,
        pg_bus,
        pg_query,
        shutdown.clone(),
    ));
    let now = 1_775_700_000i64;
    state.set_clock_override_epoch_secs(Some(now));

    for role in ["builtin.owner", "builtin.accountant"] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_own_{role}"),
                    org_id: org_id.clone(),
                    user_id: actor_owner.to_string(),
                    role_id: role.to_owned(),
                    valid_from_secs: now - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "seed".to_owned(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
    }
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_aud_1".to_owned(),
                org_id: org_id.clone(),
                user_id: actor_aud.to_string(),
                role_id: "builtin.auditor".to_owned(),
                valid_from_secs: now - 10,
                valid_to_secs: Some(now + 30 * 86_400),
                granted_by: "usr_root".to_owned(),
                grant_reason: "audit".to_owned(),
            },
            SodGovernanceMode::ControlledMatrix,
        )
        .map_err(|e| e.to_string())?;

    for (tok, act, ses, role, rs) in [
        (
            "tok_pg_owner",
            actor_owner.clone(),
            ses_owner.clone(),
            "owner",
            true,
        ),
        (
            "tok_pg_aud",
            actor_aud.clone(),
            ses_aud.clone(),
            "external_auditor",
            false,
        ),
    ] {
        state.register_bearer_session(
            tok,
            BearerSession {
                tenant_id: ten_id.clone(),
                org_id: org_id.clone(),
                actor_id: act,
                actor_kind: ActorKind::Human,
                session_id: ses,
                active_role_id: role.to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".to_owned(),
                read_sensitive: rs,
            },
        );
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
    let tok_srv = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { tok_srv.cancelled().await })
            .await;
    });

    // 1. Switch Owner -> PrimaryAccountant -> persists in PG19 & updates next pooled 8-GUC transaction!
    let (st_sw, raw_sw, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/personas/activate",
        &[
            ("Authorization", "Bearer tok_pg_owner"),
            ("Idempotency-Key", "idem-p24-pg-switch-acct-01"),
        ],
        Some(json!({ "targetPersona": "primary_accountant" })),
    )
    .await?;
    assert_eq!(st_sw, StatusCode::OK, "activate failed: {raw_sw}");

    let persisted: String = sqlx::query(
        "SELECT last_active_persona FROM public.core_membership WHERE org_id = $1 AND user_id = $2",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?
    .try_get(0)
    .map_err(|e| e.to_string())?;
    assert_eq!(persisted, "primary_accountant");

    let sess = state
        .lookup_bearer_session("tok_pg_owner")
        .ok_or_else(|| "missing".to_owned())?;
    assert_eq!(sess.active_role_id, "primary_accountant");
    assert!(!sess.read_sensitive);
    let next_ctx = TenantCtx {
        tenant_id: sess.tenant_id,
        org_id: sess.org_id,
        actor_id: sess.actor_id,
        actor_kind: sess.actor_kind,
        session_id: sess.session_id,
        active_role_id: sess.active_role_id,
        policy_epoch: sess.policy_epoch,
        staff_epoch: sess.staff_epoch,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: sess.visible_direction_ids,
        read_sensitive: sess.read_sensitive,
    };
    let mut guc_tx = TenantTx::begin(
        &rw_pool,
        TenantTxPrologue::read(
            TenantPrologueCtx::from_verified_tenant_ctx(&next_ctx, 1, false)
                .map_err(|e| e.to_string())?,
        ),
    )
    .await
    .map_err(|e| e.to_string())?;
    let observed = read_current_8guc_context(&mut guc_tx)
        .await
        .map_err(|e| e.to_string())?;
    guc_tx.commit().await.map_err(|e| e.to_string())?;
    assert_eq!(observed.active_persona, "primary_accountant");
    assert!(!observed.read_sensitive);

    // 2. Live PG19 dual-leg FLS query removes BOTH legs of sensitive entry!
    let (st_fls, _, v_fls) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger?sensitivity=commercial",
        &[("Authorization", "Bearer tok_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_fls, StatusCode::OK);
    assert_eq!(
        v_fls["data"]["visibleLines"].as_array().map(Vec::len),
        Some(2),
        "PG19 FORCE RLS must remove both legs of sensitive entry: {v_fls}"
    );
    assert_eq!(v_fls["data"]["totalDebitMinor"], json!("120000"));
    assert_eq!(v_fls["data"]["totalCreditMinor"], json!("120000"));

    let (st_dd, raw_dd, _) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger?drilldownSensitive=true",
        &[("Authorization", "Bearer tok_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_dd, StatusCode::FORBIDDEN);
    assert!(raw_dd.contains("ERR_SENSITIVE_SCOPE_DENIED"));

    // 3. AuditRead Δ1: insert & commit failures leave 0 PG rows and return ProblemDetails with 0 bytes!
    for (ins_fail, cmt_fail, expected_st, expected_cnt) in [
        (true, false, StatusCode::BAD_GATEWAY, 0i64),
        (false, true, StatusCode::BAD_GATEWAY, 0i64),
        (false, false, StatusCode::OK, 1i64),
    ] {
        state.authz.set_read_audit_faults(ins_fail, cmt_fail);
        let (st, raw, val) = http_call(
            addr,
            Method::GET,
            "/api/v1/reports/export/stream?sensitivity=pii_subject",
            &[("Authorization", "Bearer tok_pg_aud")],
            None,
        )
        .await?;
        assert_eq!(st, expected_st, "export response mismatch: {raw}");
        if expected_st == StatusCode::OK {
            assert!(raw.contains("visibleLines"));
        } else {
            assert_eq!(val["code"], json!("aifina.infra.upstream_unavailable"));
            assert!(!raw.contains("visibleLines"));
        }
        let cnt: i64 = sqlx::query(
            "SELECT COUNT(*) FROM public.authz_read_audit WHERE org_id = $1 AND user_id = $2",
        )
        .bind(&org_s)
        .bind(actor_aud.as_str())
        .fetch_one(&su)
        .await
        .map_err(|e| e.to_string())?
        .try_get(0)
        .map_err(|e| e.to_string())?;
        assert_eq!(cnt, expected_cnt);
    }

    // 4. B5 + B6 + M6 on live PG19: Switch owner back to `owner` (general read_sensitive = true).
    //    WITHOUT `?sensitivity` filter:
    //    - Executive-secret entry `jrn_...903` is WITHHELD until `authz_resource_grant` is present!
    //    - `visibleLines` uses L0 Money wire `{currency, minor}` strings!
    //    - WORM `authz_read_audit` row is STILL inserted server-side (`pii_subject`, then `executive_payroll`)!
    let (st_back, raw_back, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/personas/activate",
        &[
            ("Authorization", "Bearer tok_pg_owner"),
            ("Idempotency-Key", "idem-p24-pg-switch-owner-back-01"),
        ],
        Some(json!({ "targetPersona": "owner" })),
    )
    .await?;
    assert_eq!(
        st_back,
        StatusCode::OK,
        "activate owner back failed: {raw_back}"
    );

    let (st_no_grant, _, v_no_grant) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_no_grant, StatusCode::OK);
    assert_eq!(
        v_no_grant["data"]["visibleLines"].as_array().map(Vec::len),
        Some(4),
        "B5: executive-secret entry must be withheld without authz_resource_grant: {v_no_grant}"
    );
    assert_eq!(v_no_grant["data"]["maskedSensitiveRows"], json!(true));
    assert_eq!(v_no_grant["data"]["totalDebitMinor"], json!("620000"));
    assert_eq!(
        v_no_grant["data"]["visibleLines"][0]["debit"]["currency"],
        json!("RUB")
    );
    assert!(
        v_no_grant["data"]["visibleLines"][0]["debit"]["minor"].is_string(),
        "M6: visibleLines debit.minor must be a decimal string"
    );
    let owner_aud_1: String = sqlx::query(
        "SELECT sensitivity FROM public.authz_read_audit
         WHERE org_id = $1 AND user_id = $2
         ORDER BY occurred_at DESC, id DESC LIMIT 1",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?
    .try_get(0)
    .map_err(|e| e.to_string())?;
    assert_eq!(
        owner_aud_1, "pii_subject",
        "B6: omitting sensitivity filter must still audit sensitive rows in PG19"
    );

    // Grant matching `authz_resource_grant` in PG19 -> executive-secret entry now visible & audited as `executive_payroll`!
    sqlx::query(
        "INSERT INTO public.authz_resource_grant
         (id, org_id, created_at, version, subject_user_id, edge_kind, resource_type, resource_id, ability_id, granted_by, valid_to)
         VALUES
         ('arg_01J00000000000000000000999', $1, 1000, 1, $2, 'allow', 'payroll_register', 'pay_01J00000000000000000000999', 'abi_01J00000000000000000000066', $2, NULL)
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_with_grant, _, v_with_grant) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_with_grant, StatusCode::OK);
    assert_eq!(
        v_with_grant["data"]["visibleLines"]
            .as_array()
            .map(Vec::len),
        Some(6),
        "B5: matching PG authz_resource_grant must reveal executive-secret entry: {v_with_grant}"
    );
    assert_eq!(v_with_grant["data"]["maskedSensitiveRows"], json!(false));
    assert_eq!(v_with_grant["data"]["totalDebitMinor"], json!("1520000"));
    let owner_aud_2: String = sqlx::query(
        "SELECT sensitivity FROM public.authz_read_audit
         WHERE org_id = $1 AND user_id = $2
         ORDER BY occurred_at DESC, id DESC LIMIT 1",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?
    .try_get(0)
    .map_err(|e| e.to_string())?;
    assert_eq!(
        owner_aud_2, "executive_payroll",
        "B6: reading executive-secret rows without filter must audit as executive_payroll"
    );

    shutdown.cancel();
    Ok(())
}

#[tokio::test]
async fn live_pg19_round3_b5_grant_expiry_matching_m1_concurrent_grants_and_m3_replay()
-> Result<(), String> {
    let pg = IsolatedPg19WithOdyssey::start("aifina_api_p24_r3", "aifina_r3_su_pw", "aifina_rt_pw")
        .map_err(|e| format!("PG19 start: {e}"))?;
    let su = bootstrap_pg19(&pg).await?;

    let ten_id = TenantId::parse("ten_01J00000000000000000000078").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000078").map_err(|e| e.to_string())?;
    let actor_owner =
        ActorId::parse("usr_01J00000000000000000000073").map_err(|e| e.to_string())?;
    let actor_cfo = ActorId::parse("usr_01J00000000000000000000074").map_err(|e| e.to_string())?;
    let ses_owner =
        SessionId::parse("ses_01J00000000000000000000073").map_err(|e| e.to_string())?;
    let ses_cfo = SessionId::parse("ses_01J00000000000000000000074").map_err(|e| e.to_string())?;
    let org_s = org_id.to_string();

    let pg_now_ms: i64 = sqlx::query("SELECT (FLOOR(EXTRACT(EPOCH FROM NOW()) * 1000))::BIGINT")
        .fetch_one(&su)
        .await
        .map_err(|e| e.to_string())?
        .try_get(0)
        .map_err(|e| e.to_string())?;
    let pg_now_secs = pg_now_ms / 1000;

    let seed_sql = format!(
        "INSERT INTO public.ref_currency
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
         ON CONFLICT (code) DO NOTHING;
         INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ('{org_s}', 1000, 'Org P2.4 R3', 'RU', 'RUB', 'LEGAL_ENTITY', '{ten_id}', 1, 'ACTIVE', '{{}}')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.core_membership (id, org_id, created_at, user_id, role, last_active_persona)
         VALUES ('mem_01J00000000000000000000073', '{org_s}', 1000, '{actor_owner}', 'owner', 'owner'),
                ('mem_01J00000000000000000000074', '{org_s}', 1000, '{actor_cfo}', 'cfo', 'cfo')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.authz_ability
         (id, created_at, version, key, source, resource_type, action, sensitivity, risk_class, ai_forbidden, title, status)
         VALUES
         ('abi_01J00000000000000000000065', 0, 1, 'payroll.summary.read', 'core', 'fin_journal_line', 'read', 'commercial', 'tier_0_read', FALSE, 'Payroll Summary Read', 'active')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.fin_account (id, org_id, created_at, code, kind, currency, opened_on) VALUES
         ('acc_01J00000000000000000000126', '{org_s}', 1000, '26', 'active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000151', '{org_s}', 1000, '51', 'active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000170', '{org_s}', 1000, '70', 'passive', 'RUB', '2026-01-01')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at) VALUES
         ('acv_01J00000000000000000000126', '{org_s}', 1000, 'acc_01J00000000000000000000126', '26', 'balance', 'active', TRUE, '{{\"en\":\"26\"}}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000151', '{org_s}', 1000, 'acc_01J00000000000000000000151', '51', 'balance', 'active', TRUE, '{{\"en\":\"51\"}}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000170', '{org_s}', 1000, 'acc_01J00000000000000000000170', '70', 'balance', 'passive', TRUE, '{{\"en\":\"70\"}}', '/', '2026-01-01', 1000)
         ON CONFLICT DO NOTHING;"
    );
    sqlx::raw_sql(AssertSqlSafe(seed_sql))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

    let mut seed_tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)",
    )
    .bind(&org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency)
         VALUES
         ('jrn_01J00000000000000000000911', $1, 1000, 'jrn_01J00000000000000000000911', 'RSBU', '2026-06-15', '2026-06', 1000, 'Commercial Rent', 'regular', FALSE, $2, 'RUB'),
         ('jrn_01J00000000000000000000912', $1, 1000, 'jrn_01J00000000000000000000912', 'RSBU', '2026-06-15', '2026-06', 1000, 'Executive Bonus', 'regular', FALSE, $2, 'RUB')
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_line
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry)
         VALUES
         ('jln_01J00000000000000000000911', $1, 1000, 'jrn_01J00000000000000000000911', 'RSBU', 1, 'debit',  'acv_01J00000000000000000000126', 120000, 'RUB', 120000, 0, FALSE, FALSE),
         ('jln_01J00000000000000000000912', $1, 1000, 'jrn_01J00000000000000000000911', 'RSBU', 2, 'credit', 'acv_01J00000000000000000000151', 120000, 'RUB', 120000, 0, FALSE, FALSE),
         ('jln_01J00000000000000000000913', $1, 1000, 'jrn_01J00000000000000000000912', 'RSBU', 1, 'debit',  'acv_01J00000000000000000000126', 900000, 'RUB', 900000, 0, FALSE, TRUE),
         ('jln_01J00000000000000000000914', $1, 1000, 'jrn_01J00000000000000000000912', 'RSBU', 2, 'credit', 'acv_01J00000000000000000000170', 900000, 'RUB', 900000, 0, FALSE, TRUE)
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_line_classification
         (org_id, entry_id, is_executive_secret, executive_resource_id)
         VALUES ($1, 'jrn_01J00000000000000000000912', TRUE, 'pay_01J00000000000000000000912')
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by)
         VALUES
         ($1, 'jrn_01J00000000000000000000911', 1000, $2),
         ($1, 'jrn_01J00000000000000000000912', 1000, $2)
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    seed_tx.commit().await.map_err(|e| e.to_string())?;

    let rt_dsn = pg.direct_dsn("aifina_runtime", "aifina_rt_pw");
    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn,
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 2,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools("pod_p24_r3", rw_pool.clone(), ro_pool.clone());
    router.seed_l1_route(PodRoute {
        org_id: org_s.clone(),
        pod_id: "pod_p24_r3".to_owned(),
        db_name: "aifina_api_p24_r3".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: rw_pool.clone(),
        ro_pool,
    });

    let admission = Arc::new(PerOrgTokenBucket::new());
    let pg_bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router),
        Arc::clone(&admission),
    ));
    let pg_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router)));
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&router),
        admission,
        pg_bus,
        pg_query,
        shutdown.clone(),
    ));

    // Seed roles starting well before `t_past` so both past and live clock checks work.
    let t_past = pg_now_secs - 3_600;
    state.set_clock_override_epoch_secs(Some(t_past));
    state
        .authz
        .set_governance_mode(&org_id, SodGovernanceMode::ControlledMatrix);
    for (uid, role, mode) in [
        (
            &actor_owner,
            "builtin.owner",
            SodGovernanceMode::SoloFasttrack,
        ),
        (
            &actor_owner,
            "builtin.chief_accountant",
            SodGovernanceMode::SoloFasttrack,
        ),
        (
            &actor_cfo,
            "builtin.cfo",
            SodGovernanceMode::ControlledMatrix,
        ),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_r3_{uid}_{role}"),
                    org_id: org_id.clone(),
                    user_id: uid.to_string(),
                    role_id: role.to_owned(),
                    valid_from_secs: t_past - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "r3_seed".to_owned(),
                },
                mode,
            )
            .map_err(|e| e.to_string())?;
    }
    state.register_bearer_session(
        "tok_r3_pg_owner",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_id.clone(),
            actor_id: actor_owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: ses_owner.clone(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = build_router(Arc::clone(&state));
    let tok_srv = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { tok_srv.cancelled().await })
            .await;
    });

    // --- B5 (1): Wrong ability, wrong resource_type, wrong edge_kind, and grant expired vs live PG NOW()
    // even when `valid_to > snapshot.compiled_at_secs * 1000` MUST ALL withhold executive row! ---
    let expired_after_snapshot_ms = (t_past + 1_800) * 1000;
    sqlx::query(
        "INSERT INTO public.authz_resource_grant
         (id, org_id, created_at, version, subject_user_id, edge_kind, resource_type, resource_id, ability_id, granted_by, valid_to)
         VALUES
         ('arg_01J00000000000000000000921', $1, 1000, 1, $2, 'allow', 'payroll_register', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000065', $2, NULL),
         ('arg_01J00000000000000000000922', $1, 1000, 1, $2, 'allow', 'doc_document',     'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, NULL),
         ('arg_01J00000000000000000000923', $1, 1000, 1, $2, 'deny',  'payroll_register', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, NULL),
         ('arg_01J00000000000000000000924', $1, 1000, 1, $2, 'allow', 'payroll_register', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, $3)",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .bind(expired_after_snapshot_ms)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_b5_deny, _, v_b5_deny) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_b5_deny, StatusCode::OK);
    assert_eq!(
        v_b5_deny["data"]["visibleLines"].as_array().map(Vec::len),
        Some(2),
        "B5: mismatched ability/resource_type/edge_kind or expired vs NOW() must withhold executive row: {v_b5_deny}"
    );
    assert_eq!(v_b5_deny["data"]["maskedSensitiveRows"], json!(true));

    // --- B5 (2): Matching live grant reveals executive row, then expires while snapshot stays WARM! ---
    state.set_clock_override_epoch_secs(Some(pg_now_secs));
    let valid_60s_ms = (pg_now_secs + 60) * 1000;
    sqlx::query(
        "INSERT INTO public.authz_resource_grant
         (id, org_id, created_at, version, subject_user_id, edge_kind, resource_type, resource_id, ability_id, granted_by, valid_to)
         VALUES
         ('arg_01J00000000000000000000925', $1, 1000, 1, $2, 'allow', 'payroll_register', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, $3)",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .bind(valid_60s_ms)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_b5_ok, _, v_b5_ok) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_b5_ok, StatusCode::OK);
    assert_eq!(
        v_b5_ok["data"]["visibleLines"].as_array().map(Vec::len),
        Some(4),
        "B5: exact matching live grant must reveal executive row: {v_b5_ok}"
    );
    assert_eq!(v_b5_ok["data"]["maskedSensitiveRows"], json!(false));

    // Advance live clock past valid_to WITHOUT bumping rules_version (snapshot stays WARM!) -> MUST withhold!
    state.set_clock_override_epoch_secs(Some(pg_now_secs + 120));
    let (st_b5_warm_exp, _, v_b5_warm_exp) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_b5_warm_exp, StatusCode::OK);
    assert_eq!(
        v_b5_warm_exp["data"]["visibleLines"]
            .as_array()
            .map(Vec::len),
        Some(2),
        "B5: grant expiring while snapshot is warm must NOT qualify: {v_b5_warm_exp}"
    );
    assert_eq!(v_b5_warm_exp["data"]["maskedSensitiveRows"], json!(true));

    // Exact `executive_resource_type` check: entry requires `pay_gl_subledger_link`, so a live
    // `payroll_register` grant must NOT qualify until a matching `pay_gl_subledger_link` grant exists.
    state.set_clock_override_epoch_secs(Some(pg_now_secs));
    sqlx::query(
        "UPDATE public.fin_journal_line_classification
         SET executive_resource_type = 'pay_gl_subledger_link'
         WHERE org_id = $1 AND entry_id = 'jrn_01J00000000000000000000912'",
    )
    .bind(&org_s)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    let (st_rt_mismatch, _, v_rt_mismatch) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_rt_mismatch, StatusCode::OK);
    assert_eq!(
        v_rt_mismatch["data"]["visibleLines"]
            .as_array()
            .map(Vec::len),
        Some(2),
        "B5: grant with mismatched resource_type must withhold executive row: {v_rt_mismatch}"
    );
    sqlx::query(
        "INSERT INTO public.authz_resource_grant
         (id, org_id, created_at, version, subject_user_id, edge_kind, resource_type, resource_id, ability_id, granted_by, valid_to)
         VALUES
         ('arg_01J00000000000000000000926', $1, 1000, 1, $2, 'allow', 'pay_gl_subledger_link', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, $3)",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .bind(valid_60s_ms)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    let (st_rt_match, _, v_rt_match) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_rt_match, StatusCode::OK);
    assert_eq!(
        v_rt_match["data"]["visibleLines"].as_array().map(Vec::len),
        Some(4),
        "B5: exact matching resource_type + ability + live valid_to must reveal executive row: {v_rt_match}"
    );

    // --- M1 (1): 4 concurrent HTTP role grants against live PG19 serialize cleanly with exact version parity ---
    state.set_clock_override_epoch_secs(Some(pg_now_secs));
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: actor_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_r3_pg_grant".to_owned(),
        issued_at_epoch_seconds: pg_now_secs - 5,
        max_age_seconds: 300,
    });
    let rv_start = state
        .authz
        .with_lock(|st| Ok(st.registry.rules_version(&org_id)))
        .map_err(|e| e.to_string())?;

    let (g1, g2, g3, g4) = tokio::join!(
        http_call(
            addr,
            Method::POST,
            "/api/v1/authz/roles/grant",
            &[
                ("Authorization", "Bearer tok_r3_pg_owner"),
                ("Idempotency-Key", "idem-r3-m1-conc-grant-01"),
                ("X-Human-Actor-Proof", "mfa_r3_pg_grant"),
            ],
            Some(json!({
                "userId": "usr_01J00000000000000000000101",
                "roleId": "builtin.warehouse_manager"
            })),
        ),
        http_call(
            addr,
            Method::POST,
            "/api/v1/authz/roles/grant",
            &[
                ("Authorization", "Bearer tok_r3_pg_owner"),
                ("Idempotency-Key", "idem-r3-m1-conc-grant-02"),
                ("X-Human-Actor-Proof", "mfa_r3_pg_grant"),
            ],
            Some(json!({
                "userId": "usr_01J00000000000000000000102",
                "roleId": "builtin.warehouse_manager"
            })),
        ),
        http_call(
            addr,
            Method::POST,
            "/api/v1/authz/roles/grant",
            &[
                ("Authorization", "Bearer tok_r3_pg_owner"),
                ("Idempotency-Key", "idem-r3-m1-conc-grant-03"),
                ("X-Human-Actor-Proof", "mfa_r3_pg_grant"),
            ],
            Some(json!({
                "userId": "usr_01J00000000000000000000103",
                "roleId": "builtin.warehouse_manager"
            })),
        ),
        http_call(
            addr,
            Method::POST,
            "/api/v1/authz/roles/grant",
            &[
                ("Authorization", "Bearer tok_r3_pg_owner"),
                ("Idempotency-Key", "idem-r3-m1-conc-grant-04"),
                ("X-Human-Actor-Proof", "mfa_r3_pg_grant"),
            ],
            Some(json!({
                "userId": "usr_01J00000000000000000000104",
                "roleId": "builtin.warehouse_manager"
            })),
        ),
    );
    for (idx, res) in [g1, g2, g3, g4].into_iter().enumerate() {
        let (st, raw, _) = res?;
        assert_eq!(
            st,
            StatusCode::CREATED,
            "concurrent grant {idx} failed: {raw}"
        );
    }

    let pg_versions: Vec<i64> = sqlx::query(
        "SELECT version FROM public.authz_rules_version WHERE org_id = $1 ORDER BY version",
    )
    .bind(&org_s)
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?
    .into_iter()
    .map(|r| r.try_get::<i64, _>(0).map_err(|e| e.to_string()))
    .collect::<Result<Vec<_>, _>>()?;
    let expected_versions: Vec<i64> = (1..=4)
        .map(|d| i64::try_from(rv_start + d).unwrap_or(i64::MAX))
        .collect();
    assert_eq!(
        pg_versions, expected_versions,
        "M1: persisted PG authz_rules_version must be strictly sequential with zero duplicates"
    );
    let live_rv = state
        .authz
        .with_lock(|st| Ok(st.registry.rules_version(&org_id)))
        .map_err(|e| e.to_string())?;
    assert_eq!(
        i64::try_from(live_rv).unwrap_or(i64::MAX),
        *pg_versions.last().ok_or("missing persisted version")?,
        "M1: live registry rules_version must match PG max persisted rules_version"
    );

    // --- M1 (2): Direct PG CAS blocks two concurrent writers racing on the SAME rules_version ---
    let race_ver = i64::try_from(live_rv + 1).unwrap_or(i64::MAX);
    let make_ctx = || TenantCtx {
        tenant_id: ten_id.clone(),
        org_id: org_id.clone(),
        actor_id: actor_owner.clone(),
        actor_kind: ActorKind::Human,
        session_id: ses_owner.clone(),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
    };
    let attempt_bump = |pool: sqlx::PgPool, ctx: TenantCtx, ver: i64, ts_ms: i64| async move {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)?;
        let mut tx = TenantTx::begin(&pool, TenantTxPrologue::write(prologue)).await?;
        bump_authz_rules_version_in_tx(&mut tx, ctx.org_id.as_str(), None, ver, ts_ms, "cas_race")
            .await?;
        tx.commit().await
    };
    let (r_cas_a, r_cas_b) = tokio::join!(
        attempt_bump(rw_pool.clone(), make_ctx(), race_ver, pg_now_ms + 1),
        attempt_bump(rw_pool.clone(), make_ctx(), race_ver, pg_now_ms + 2),
    );
    let ok_count = usize::from(r_cas_a.is_ok()) + usize::from(r_cas_b.is_ok());
    let conflict_count = usize::from(matches!(
        r_cas_a,
        Err(PgStoreError::IdempotencyRevisionMismatch(_))
    )) + usize::from(matches!(
        r_cas_b,
        Err(PgStoreError::IdempotencyRevisionMismatch(_))
    ));
    assert_eq!(ok_count, 1, "exactly one concurrent CAS bump must succeed");
    assert_eq!(
        conflict_count, 1,
        "competing same-version bump must fail closed with IdempotencyRevisionMismatch"
    );

    // --- M3 on live PG19 PgCommandBus: T14 idempotent replay MUST NOT re-arm cleared SOD-01 latch ---
    let ctx_owner_chief = TenantCtx {
        active_role_id: "chief_accountant".to_owned(),
        ..make_ctx()
    };
    let ctx_owner = make_ctx();
    let ctx_cfo = TenantCtx {
        actor_id: actor_cfo.clone(),
        session_id: ses_cfo.clone(),
        active_role_id: "cfo".to_owned(),
        ..make_ctx()
    };
    let proof_own = HumanActorProof {
        actor_user_id: actor_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_r3_pg_m3_own".to_owned(),
        issued_at_epoch_seconds: pg_now_secs - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_own.clone());
    let proof_cfo = HumanActorProof {
        actor_user_id: actor_cfo.clone(),
        session_id: ses_cfo.clone(),
        proof_token: "mfa_r3_pg_m3_cfo".to_owned(),
        issued_at_epoch_seconds: pg_now_secs - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_cfo.clone());

    let acct = "40702810900000009999";
    let upsert_env = CommandEnvelope {
        command_key: "party.bank_account.upsert".to_owned(),
        idempotency_key: "idem-r3-pg-m3-upsert-01".to_owned(),
        payload: json!({ "bankAccount": acct }),
    };
    let rec1 = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own.clone()),
        state
            .command_bus
            .dispatch(&ctx_owner_chief, upsert_env.clone()),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(!rec1.idempotency_replayed);

    // CFO confirms first payment -> clears latch!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_cfo),
        state.command_bus.dispatch(
            &ctx_cfo,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-r3-pg-m3-cfo-pay-01".to_owned(),
                payload: json!({
                    "resourceId": "pay_r3_pg_1",
                    "bankAccount": acct,
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    // Replay the original upsert through live PG19 cmd_receipt -> idempotency_replayed == true!
    let rec_replay = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own.clone()),
        state.command_bus.dispatch(&ctx_owner_chief, upsert_env),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        rec_replay.idempotency_replayed,
        "PG19 cmd_receipt must report idempotency_replayed == true"
    );

    // Owner's subsequent approval MUST succeed because replay did NOT re-arm the cleared latch!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own),
        state.command_bus.dispatch(
            &ctx_owner,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-r3-pg-m3-own-pay-02".to_owned(),
                payload: json!({
                    "resourceId": "pay_r3_pg_2",
                    "bankAccount": acct,
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    shutdown.cancel();
    Ok(())
}
