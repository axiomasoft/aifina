//! End-to-end live PG 19 + Axum 0.8 suite for `M01..M14` RLS mutation kill-rate (`EXIT 13`
//! survivor verification), 8-GUC `RlsPrologue8Guc` propagation, and Art. 86 NK RF Tax Hygiene
//! (`SOD-08` cross-INN ban, L0 MChD 003 gateway, `ClientDirectEgressPolicy`, and
//! `TaxHygieneAdvisorySignal`) (`P2.2 §4.2`).

#![forbid(unsafe_code)]

use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::process::Command;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aifina_api::{
    ApiConfig, ApiState, BearerSession, PartnerClientGrantRecord, TreasurerSessionObservation,
    build_router,
};
use aifina_ci::rls_mutation_suite::{
    ALL_MUTANT_IDS, RlsMutationSuiteConfig, enforce_rls_mutation_verdict,
    run_rls_mutation_suite_on_live_db,
};
use aifina_ci::{CiError, EXIT_RLS_MUTATION_SURVIVOR};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId, canonicalize_jcs_string};
use aifina_ports::{CommandBus, HumanActorProof, SemanticQuery};
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PerOrgTokenBucket, PgCommandBus, PgSemanticQuery,
    PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind, PoolFactoryConfig, PoolProfile,
    apply_control_plane_migrations,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

struct TestPg19 {
    container: String,
    port: u16,
    db: String,
}

impl TestPg19 {
    fn start(tag: &str) -> Result<Self, String> {
        let l = StdTcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        drop(l);
        let container = format!("aifina-api-p22-{tag}-{}-{port}", std::process::id());
        let _ = Command::new("docker")
            .args(["rm", "-f", &container])
            .output();
        let out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &container,
                "-e",
                "POSTGRES_PASSWORD=aifina_api_su_pw",
                "-e",
                "POSTGRES_DB=aifina_api_p22",
                "-p",
                &format!("127.0.0.1:{port}:5432"),
                "postgres:19.0-trixie",
                "postgres",
                "-c",
                "password_encryption=scram-sha-256",
                "-c",
                "jit=off",
                "-c",
                "timezone=UTC",
            ])
            .output()
            .map_err(|e| format!("docker run failed: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let ok = Command::new("docker")
                .args([
                    "exec",
                    &container,
                    "psql",
                    "-U",
                    "postgres",
                    "-d",
                    "aifina_api_p22",
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .is_ok_and(|o| o.status.success());
            if ok && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = Command::new("docker")
                    .args(["rm", "-f", &container])
                    .output();
                return Err("timed out waiting for pg19 container".to_owned());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(Self {
            container,
            port,
            db: "aifina_api_p22".to_owned(),
        })
    }

    fn dsn(&self, user: &str, pw: &str) -> String {
        format!("postgres://{user}:{pw}@127.0.0.1:{}/{}", self.port, self.db)
    }
}

impl Drop for TestPg19 {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.container])
            .output();
    }
}

async fn connect_raw(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

async fn bootstrap_pg19(pg: &TestPg19) -> Result<PgPool, String> {
    let su = connect_raw(&pg.dsn("postgres", "aifina_api_su_pw")).await?;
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
    sqlx::raw_sql(AssertSqlSafe(DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("dp idemp: {e}"))?;
    sqlx::raw_sql(AssertSqlSafe(PG19_SDK_BASELINE_TABLES_RLS_SQL.to_owned()))
        .execute(&su)
        .await
        .map_err(|e| format!("0003: {e}"))?;
    Ok(su)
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
    let req = builder
        .body(Full::new(Bytes::from(raw_bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let text = String::from_utf8(bytes.to_vec()).map_err(|e| e.to_string())?;
    let parsed = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}));
    Ok((status, text, parsed))
}

#[tokio::test]
async fn all_14_mutants_killed_exit_13_on_survivor_and_art86_live_e2e() -> Result<(), String> {
    let pg = TestPg19::start("e2e")?;
    let su = bootstrap_pg19(&pg).await?;
    let rt_dsn = pg.dsn("aifina_runtime", "aifina_rt_pw");

    // 1. Run all 8 static invariants (C01..C08) + all 14 S05.04 mutants (M01..M14) on live PG 19
    let cfg = RlsMutationSuiteConfig {
        mutations: ALL_MUTANT_IDS.iter().map(|s| (*s).to_owned()).collect(),
        expect_killed: 14,
        module_filter: None,
    };
    let report = run_rls_mutation_suite_on_live_db(&su, &rt_dsn, &cfg)
        .await
        .map_err(|e| format!("live M01..M14 suite failed: {e}"))?;

    assert_eq!(report.catalog_checks.len(), 8);
    assert!(
        report.catalog_checks.iter().all(|c| c.passed),
        "all C01..C08 checks must pass: {:?}",
        report.catalog_checks
    );
    assert_eq!(report.mutants.len(), 14);
    assert_eq!(report.killed_count, 14);
    assert_eq!(report.survived_count, 0);
    let observed_ids: Vec<&str> = report.mutants.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(observed_ids, ALL_MUTANT_IDS.to_vec());
    enforce_rls_mutation_verdict(&report, 14)
        .map_err(|e| format!("clean verdict unexpectedly failed: {e}"))?;

    // Verify EXIT 13 when any mutant survives!
    let mut simulated_survivor = report.clone();
    simulated_survivor.mutants[2].killed = false;
    simulated_survivor.killed_count = 13;
    simulated_survivor.survived_count = 1;
    let survivor_err = enforce_rls_mutation_verdict(&simulated_survivor, 14);
    match survivor_err {
        Err(ref err @ CiError::RlsMutationSurvivor(_)) => {
            assert_eq!(err.exit_code(), EXIT_RLS_MUTATION_SURVIVOR);
            assert_eq!(err.exit_code(), 13);
        }
        other => {
            return Err(format!(
                "expected RlsMutationSurvivor (EXIT 13), got {other:?}"
            ));
        }
    }

    // 2. Spin up live Axum 0.8 server (`aifina-api`) wired to live PG 19 `PlacementRouter` + `CommandBus`
    let ten_id = TenantId::parse("ten_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_alpha = OrgId::parse("org_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_beta = OrgId::parse("org_01J00000000000000000000002").map_err(|e| e.to_string())?;
    let actor_owner =
        ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let session_owner = SessionId::generate();

    // Bump org_alpha placement_epoch to 3 in DB to verify non-default epoch propagation in 8-GUC prologue
    sqlx::query("UPDATE public.core_organization SET placement_epoch = 3 WHERE id = $1")
        .bind(org_alpha.as_str())
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::HttpOltp,
        max_connections: 16,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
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

    let router_pg = Arc::new(PlacementRouter::with_control_plane(cp_pool));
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
        cmd_bus,
        sem_query,
        shutdown,
    ));

    state.set_clock_override_epoch_secs(Some(1_765_000_000));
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
    state.register_human_actor_proof(HumanActorProof {
        proof_token: "hproof_owner_valid_001".to_owned(),
        actor_user_id: actor_owner.clone(),
        session_id: session_owner.clone(),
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

    // 3. Verify all 8 canonical `axioma.*` GUCs are populated in Barrier 5 (including placement_epoch = 3!)
    let (st_probe, _, val_probe) = http_call(
        addr,
        Method::GET,
        "/api/v1/tenancy/rls-probe",
        "tok_owner_solo",
        None,
        None,
        None,
    )
    .await?;
    assert_eq!(st_probe, StatusCode::OK);
    let pro = &val_probe["data"]["prologue"];
    assert_eq!(pro["tenantId"].as_str(), Some(ten_id.as_str()));
    assert_eq!(pro["orgId"].as_str(), Some(org_alpha.as_str()));
    assert_eq!(pro["actorId"].as_str(), Some(actor_owner.as_str()));
    assert_eq!(pro["activePersona"].as_str(), Some("builtin.owner"));
    assert_eq!(
        pro["visibleDirectionIds"].as_str(),
        Some("dir_01J00000000000000000000001")
    );
    assert_eq!(pro["readSensitive"].as_bool(), Some(true));
    assert_eq!(pro["sandbox"].as_bool(), Some(false));
    assert_eq!(pro["placementEpoch"].as_i64(), Some(3));

    // 4. SOD-08 Cross-INN Batch Signing Ban: HTTP 403 `aifina.auth.tax_hygiene_cross_inn_ban` in JCS
    //    even for `builtin.owner` in `SOLO_FASTTRACK` mode!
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
        // Verify response body is strictly canonical RFC 8785 JCS
        let recanon = canonicalize_jcs_string(&val).map_err(|e| e.to_string())?;
        assert_eq!(raw_jcs, recanon, "RFC 9457 Problem Details must be JCS");
    }

    // Positive control: single-INN batch succeeds through live CommandBus + PG 19 TenantTx!
    let (st_ok, _, val_ok) = http_call(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        "tok_owner_solo",
        Some("art86_same_inn_ok_0123456789abcd"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "governanceMode": "SOLO_FASTTRACK",
            "targets": [
                { "documentId": "pay_1", "documentKind": "payment_order", "inn": "7707083893" },
                { "documentId": "pay_2", "documentKind": "payment_order", "inn": "7707083893" }
            ]
        })),
    )
    .await?;
    assert_eq!(
        st_ok,
        StatusCode::CREATED,
        "same-INN batch must succeed: {val_ok}"
    );

    // 5. L0 Partner Gateway MChD 003 Gate: missing mchd_registry_guid -> HTTP 403 `aifina.auth.mchd_required`
    state.register_partner_grant(PartnerClientGrantRecord {
        partner_firm_id: "prt_01J00000000000000000000001".to_owned(),
        org_id: org_alpha.clone(),
        mchd_registry_guid: None,
        status: "ACTIVE".to_owned(),
        engagement_epoch: 1,
    });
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
            "partnerFirmId": "prt_01J00000000000000000000001"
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

    // Register active MChD 003 -> L0 submission succeeds (201 Created)!
    state.register_partner_grant(PartnerClientGrantRecord {
        partner_firm_id: "prt_01J00000000000000000000001".to_owned(),
        org_id: org_alpha.clone(),
        mchd_registry_guid: Some("550e8400-e29b-41d4-a716-446655440000".to_owned()),
        status: "ACTIVE".to_owned(),
        engagement_epoch: 1,
    });
    let (st_mchd_ok, _, val_mchd_ok) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_owner_solo",
        Some("art86_l0_with_mchd_0123456789abc"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "partner_l0_gateway",
            "partnerFirmId": "prt_01J00000000000000000000001"
        })),
    )
    .await?;
    assert_eq!(
        st_mchd_ok,
        StatusCode::CREATED,
        "L0 submission with active MChD 003 must succeed: {val_mchd_ok}"
    );

    // 6. ClientDirectEgressPolicy blocks routing independent entity through foreign corporate tunnel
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

    // 7. TaxHygieneAdvisorySignal detects overlapping non-partner treasurer IP/device fingerprint
    let sig1 = state.record_treasurer_sign_fingerprint(TreasurerSessionObservation {
        client_fingerprint: "ip:198.51.100.42|dev:fp_abc".to_owned(),
        org_id: org_alpha.clone(),
        inn: "7707083893".to_owned(),
        has_active_partner_grant: false,
        holding_perimeter_id: None,
    });
    assert!(sig1.is_none());
    let sig2 = state.record_treasurer_sign_fingerprint(TreasurerSessionObservation {
        client_fingerprint: "ip:198.51.100.42|dev:fp_abc".to_owned(),
        org_id: org_beta.clone(),
        inn: "7728168971".to_owned(),
        has_active_partner_grant: false,
        holding_perimeter_id: None,
    });
    let signal = sig2.ok_or("expected TaxHygieneAdvisorySignal on independent org overlap")?;
    assert_eq!(
        signal.signal_code,
        "aifina.tax_hygiene.treasurer_ip_overlap"
    );
    assert_eq!(signal.overlapping_inns.len(), 2);

    // Partner-granted or same-holding sessions do NOT trigger false advisory
    let sig_partner = state.record_treasurer_sign_fingerprint(TreasurerSessionObservation {
        client_fingerprint: "ip:198.51.100.42|dev:fp_abc".to_owned(),
        org_id: org_beta.clone(),
        inn: "7728168971".to_owned(),
        has_active_partner_grant: true,
        holding_perimeter_id: None,
    });
    assert!(sig_partner.is_none());

    server.abort();
    rt_pool.close().await;
    su.close().await;
    Ok(())
}
