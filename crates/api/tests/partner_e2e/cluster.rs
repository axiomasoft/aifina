//! Shared real PG 19 (1 Control Plane + 2 Data Plane Pods `pod_01` / `pod_02`) cluster harness
//! for the `P2.7` production E2E suite.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, PgServerConfig};
use aifina_ci::pg19_odyssey::IsolatedPg19WithOdyssey;
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, DataPlanePoolFactory, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, PoolFactoryConfig, PoolProfile,
    apply_control_plane_migrations, apply_data_plane_p23_migrations,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STD;
use ed25519_dalek::SigningKey;
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::{
    TEST_AXLIC_ISSUER_SEED, TEST_AXLIC_KEY_ID, TEST_CP_AUTH_SEED, TEST_PARTNER_ASSERTION_SEED,
    TEST_PARTNER_KEY_ID, TEST_TARIFFLER_KEY_ID, TEST_TARIFFLER_SEED, connect_raw, dsn_with_db,
};

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

pub(crate) struct PgPartnerCluster {
    pub(crate) pg: IsolatedPg19WithOdyssey,
    pub(crate) su_cp: PgPool,
    pub(crate) su_pod1: PgPool,
    pub(crate) su_pod2: PgPool,
    pub(crate) cp_pool: PgPool,
    pub(crate) pod1_dsn: String,
    pub(crate) pod2_dsn: String,
    pub(crate) work_dir: PathBuf,
}

impl PgPartnerCluster {
    pub(crate) async fn start(tag: &str) -> Result<Self, String> {
        let pg = IsolatedPg19WithOdyssey::start("postgres", "postgres_su_pw", "aifina_rt_pw")?;
        Self::open(tag, pg).await
    }

    pub(crate) async fn start_with_statement_stats(tag: &str) -> Result<Self, String> {
        let pg = IsolatedPg19WithOdyssey::start_with_statement_stats(
            "postgres",
            "postgres_su_pw",
            "aifina_rt_pw",
        )?;
        let cluster = Self::open(tag, pg).await?;
        sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_stat_statements").execute(&cluster.su_cp).await
            .map_err(|e| format!("radar observer needs pg_stat_statements installed and preloaded on the test PostgreSQL server: {e}"))?;
        let tracks: bool = sqlx::query_scalar("SELECT current_setting('pg_stat_statements.track') IN ('top','all') AND current_setting('pg_stat_statements.track_utility')::boolean AND current_setting('compute_query_id') IN ('on','auto')")
            .fetch_one(&cluster.su_cp).await.map_err(|e| format!("radar observer requires shared_preload_libraries containing pg_stat_statements (restart PostgreSQL after configuring it): {e}"))?;
        if !tracks {
            return Err("radar observer needs compute_query_id=auto/on, pg_stat_statements.track=top/all and pg_stat_statements.track_utility=on".into());
        }
        Ok(cluster)
    }

    async fn open(tag: &str, pg: IsolatedPg19WithOdyssey) -> Result<Self, String> {
        let su_cp = connect_raw(&pg.direct_dsn("postgres", &pg.super_pw)).await?;
        sqlx::query("ALTER SYSTEM SET autovacuum = off")
            .execute(&su_cp)
            .await
            .map_err(|e| format!("disable test autovacuum: {e}"))?;
        sqlx::query("SELECT pg_reload_conf()")
            .execute(&su_cp)
            .await
            .map_err(|e| format!("reload test pg conf: {e}"))?;
        sqlx::raw_sql(AssertSqlSafe(CLUSTER_INIT_SQL.to_owned()))
            .execute(&su_cp)
            .await
            .map_err(|e| format!("cluster init: {e}"))?;
        sqlx::raw_sql(
            "ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw'; \
             ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw'; \
             ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw'; \
             ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
             ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';",
        )
        .execute(&su_cp)
        .await
        .map_err(|e| format!("role passwords: {e}"))?;

        apply_control_plane_migrations(&su_cp)
            .await
            .map_err(|e| format!("cp migrations: {e}"))?;
        sqlx::query("ALTER ROLE cp_entitlement_applier WITH PASSWORD 'aifina_ap_pw'")
            .execute(&su_cp)
            .await
            .map_err(|e| e.to_string())?;

        for db in ["pod_01", "pod_02"] {
            sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {db}")))
                .execute(&su_cp)
                .await
                .map_err(|e| format!("create database {db}: {e}"))?;
        }

        let su_pod1_dsn = dsn_with_db(&pg.direct_dsn("postgres", &pg.super_pw), "pod_01");
        let su_pod2_dsn = dsn_with_db(&pg.direct_dsn("postgres", &pg.super_pw), "pod_02");
        let su_pod1 = connect_raw(&su_pod1_dsn).await?;
        let su_pod2 = connect_raw(&su_pod2_dsn).await?;

        for (pod_name, pool) in [("pod_01", &su_pod1), ("pod_02", &su_pod2)] {
            for (label, sql) in [
                ("00_init", CLUSTER_INIT_SQL),
                ("0002_rls", PG19_8GUC_AND_PAIRED_RLS_DDL_SQL),
                ("0003_sdk", PG19_SDK_BASELINE_TABLES_RLS_SQL),
                (
                    "SDK domain",
                    aifina_store_pg::sdk_adapters::SDK_PG19_SCHEMA_SQL,
                ),
                ("0002_dp_idemp", DATA_PLANE_IDEMPOTENCY_DDL_SQL),
            ] {
                sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
                    .execute(pool)
                    .await
                    .map_err(|e| format!("{pod_name} {label}: {e}"))?;
            }
            apply_data_plane_p23_migrations(pool)
                .await
                .map_err(|e| format!("{pod_name} dp p23 migrations: {e}"))?;
            sqlx::query(
                "INSERT INTO public.ref_currency \
                 (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
                 VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
                 ON CONFLICT (code) DO NOTHING",
            )
            .execute(pool)
            .await
            .map_err(|e| format!("{pod_name} ref_currency: {e}"))?;
        }

        let pod1_dsn = dsn_with_db(&pg.direct_dsn("aifina_runtime", "aifina_rt_pw"), "pod_01");
        let pod2_dsn = dsn_with_db(&pg.direct_dsn("aifina_runtime", "aifina_rt_pw"), "pod_02");
        let mig1_dsn = dsn_with_db(&pg.direct_dsn("aifina_migrator", "aifina_mig_pw"), "pod_01");
        let mig2_dsn = dsn_with_db(&pg.direct_dsn("aifina_migrator", "aifina_mig_pw"), "pod_02");

        for (pod_id, dsn, mig) in [
            ("pod_01", &pod1_dsn, &mig1_dsn),
            ("pod_02", &pod2_dsn, &mig2_dsn),
        ] {
            sqlx::query(
                "INSERT INTO aifina_cp.cp_pod_catalog \
                 (pod_id, tier_kind, region_code, odyssey_rw_endpoint, odyssey_ro_endpoint, \
                  direct_pg_migrator_dsn_ref, capacity_max_orgs, status) \
                 VALUES ($1, 'SHARED_POD', 'ru-msk', $2, $2, $3, 500, 'ONLINE_ACCEPTING') \
                 ON CONFLICT (pod_id) DO NOTHING",
            )
            .bind(pod_id)
            .bind(dsn)
            .bind(mig)
            .execute(&su_cp)
            .await
            .map_err(|e| format!("seed {pod_id} catalog: {e}"))?;
        }

        let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
            profile: PoolProfile::ControlPlaneRuntime,
            max_connections: 12,
            acquire_timeout_ms: 2_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| format!("cp_pool: {e}"))?;

        let work_dir =
            std::env::temp_dir().join(format!("aifina_p27_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work_dir);
        std::fs::create_dir_all(work_dir.join("ext_kr")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(work_dir.join("pg_data")).map_err(|e| e.to_string())?;
        std::fs::write(work_dir.join("cp_auth.key"), hex::encode(TEST_CP_AUTH_SEED))
            .map_err(|e| e.to_string())?;
        std::fs::write(
            work_dir.join("partner_assertion.key"),
            hex::encode(TEST_PARTNER_ASSERTION_SEED),
        )
        .map_err(|e| e.to_string())?;
        std::fs::write(
            work_dir.join("axlic_issuer.key"),
            hex::encode(TEST_AXLIC_ISSUER_SEED),
        )
        .map_err(|e| e.to_string())?;
        let trf_sk = SigningKey::from_bytes(&TEST_TARIFFLER_SEED);
        let trf_pub = B64_STD.encode(trf_sk.verifying_key().to_bytes());
        std::fs::write(
            work_dir.join("tariffler_keys.json"),
            json!({ "keys": { TEST_TARIFFLER_KEY_ID: trf_pub } }).to_string(),
        )
        .map_err(|e| e.to_string())?;

        Ok(Self {
            pg,
            su_cp,
            su_pod1,
            su_pod2,
            cp_pool,
            pod1_dsn,
            pod2_dsn,
            work_dir,
        })
    }

    pub(crate) fn production_pg_config(&self, include_partner_key: bool) -> PgServerConfig {
        let lic_sk = SigningKey::from_bytes(&TEST_AXLIC_ISSUER_SEED);
        let lic_pub = B64_STD.encode(lic_sk.verifying_key().to_bytes());
        let axlic_keys_json = json!({ "keys": { TEST_AXLIC_KEY_ID: lic_pub } }).to_string();
        PgServerConfig {
            payroll_egress_config_path: None,
            cp_dsn: self.pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
            cp_entitlement_applier_dsn: Some(
                self.pg.direct_dsn("cp_entitlement_applier", "aifina_ap_pw"),
            ),
            oidc: Default::default(),
            default_pod_id: Some("pod_01".to_owned()),
            default_pod_rw_dsn: Some(self.pod1_dsn.clone()),
            default_pod_ro_dsn: Some(self.pod1_dsn.clone()),
            default_pod_worker_dsn: Some(dsn_with_db(
                &self.pg.direct_dsn("aifina_worker", "aifina_wrk_pw"),
                "pod_01",
            )),
            default_pod_migrator_dsn: None,
            pii_retention_keyring_path: Some(self.work_dir.join("ext_kr/retention.jcs")),
            pii_db_data_dir: Some(self.work_dir.join("pg_data")),
            pii_worm_history_path: None,
            pii_worm_signing_key_path: None,
            pii_operator: None,
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: Some(self.work_dir.join("cp_auth.key")),
            cp_authority_key_id: Some("cp-auth-p27".to_owned()),
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: Some(axlic_keys_json),
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: Some(self.work_dir.join("axlic_issuer.key")),
            axlic_issuer_key_id: Some(TEST_AXLIC_KEY_ID.to_owned()),
            tariffler_verifying_keys_path: Some(self.work_dir.join("tariffler_keys.json")),
            partner_assertion_signing_key_path: include_partner_key
                .then(|| self.work_dir.join("partner_assertion.key")),
            partner_assertion_key_id: Some(TEST_PARTNER_KEY_ID.to_owned()),
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        }
    }

    pub(crate) async fn boot_production_replica(
        &self,
    ) -> Result<(Arc<ApiState>, SocketAddr, CancellationToken), String> {
        let cancel = CancellationToken::new();
        let state = Arc::new(
            ApiState::new_production_pg(
                ApiConfig::default(),
                self.production_pg_config(true),
                cancel.clone(),
            )
            .await
            .map_err(|p| format!("new_production_pg failed: {} ({})", p.code, p.detail))?,
        );
        state.enable_authority_enforcement(false);
        let pod2_rw = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: self.pod2_dsn.clone(),
            profile: PoolProfile::HttpOltp,
            max_connections: 16,
            acquire_timeout_ms: 2_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| format!("pod2 rw_pool: {e}"))?;
        let pod2_ro = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: self.pod2_dsn.clone(),
            profile: PoolProfile::ReadOnlyStandby,
            max_connections: 12,
            acquire_timeout_ms: 1_500,
            enable_migrations: false,
        })
        .await
        .map_err(|e| format!("pod2 ro_pool: {e}"))?;
        if let Some(ref router) = state.placement_router {
            router.register_pod_pools("pod_02", pod2_rw, pod2_ro);
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let app = crate::jwt_harness::router(Arc::clone(&state));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok((state, addr, cancel))
    }

    /// Counts completed SQL statements on both pod databases using only the control-plane connection.
    pub(crate) async fn pod_statement_counts(&self) -> Result<PodStatementCounts, String> {
        let (first, second, evictions, reset) = sqlx::query_as::<_, (i64, i64, i64, String)>(
            "SELECT COALESCE(SUM(s.calls) FILTER (WHERE d.datname='pod_01'),0)::bigint, \
                    COALESCE(SUM(s.calls) FILTER (WHERE d.datname='pod_02'),0)::bigint, \
                    (SELECT dealloc FROM pg_stat_statements_info), \
                    (SELECT stats_reset::text FROM pg_stat_statements_info) \
             FROM pg_stat_statements(false) s JOIN pg_database d ON d.oid=s.dbid \
             WHERE d.datname IN ('pod_01','pod_02')",
        )
        .fetch_one(&self.su_cp)
        .await
        .map_err(|e| {
            format!("read radar SQL counters (pg_stat_statements must be preloaded): {e}")
        })?;
        Ok(PodStatementCounts {
            calls: [first, second],
            evictions,
            reset,
        })
    }

    pub(crate) fn pod_su(&self, pod_id: &str) -> &PgPool {
        if pod_id == "pod_02" {
            &self.su_pod2
        } else {
            &self.su_pod1
        }
    }
}

pub(crate) struct PodStatementCounts {
    calls: [i64; 2],
    evictions: i64,
    reset: String,
}

impl PodStatementCounts {
    pub(crate) fn delta_since(&self, before: &Self) -> Result<[i64; 2], String> {
        if self.evictions != before.evictions || self.reset != before.reset {
            return Err(
                "PostgreSQL reset or evicted statement counters during radar measurement".into(),
            );
        }
        Ok([
            self.calls[0] - before.calls[0],
            self.calls[1] - before.calls[1],
        ])
    }
}
