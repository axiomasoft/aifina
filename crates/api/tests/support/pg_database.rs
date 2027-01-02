//! Direct PostgreSQL integration scenarios share one server and keep independent catalogs.

use std::sync::OnceLock;

use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, apply_control_plane_migrations,
};
use aifina_testkit::TestPg19;
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};
use tokio::sync::Mutex;

const ADMIN_PASSWORD: &str = "api_fixture_admin";
const CLUSTER_INIT: &str =
    include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const ROLE_PASSWORDS: &str = "ALTER ROLE aifina_migrator WITH PASSWORD 'aifina_mig_pw';
    ALTER ROLE aifina_runtime WITH PASSWORD 'aifina_rt_pw';
    ALTER ROLE aifina_worker WITH PASSWORD 'aifina_wrk_pw';
    ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw';
    ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";
static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
static CLUSTER_BOOTSTRAP: Mutex<()> = Mutex::const_new(());

pub(crate) struct TestDatabase {
    server: &'static TestPg19,
    name: &'static str,
}

impl TestDatabase {
    pub(crate) fn dsn(&self, user: &str, password: &str) -> String {
        self.server.dsn(self.name, user, password)
    }

    pub(crate) async fn create(
        name: &'static str,
        with_control_plane: bool,
    ) -> Result<(Self, PgPool), String> {
        Self::with_baseline(name, with_control_plane, PG19_SDK_BASELINE_TABLES_RLS_SQL).await
    }

    pub(crate) async fn with_baseline(
        name: &'static str,
        with_control_plane: bool,
        baseline: &str,
    ) -> Result<(Self, PgPool), String> {
        let server = SERVER
            .get_or_init(|| TestPg19::start("api", "postgres", ADMIN_PASSWORD))
            .as_ref()
            .map_err(Clone::clone)?;
        let db = Self { server, name };
        let admin = PgPool::connect(&server.dsn("postgres", "postgres", ADMIN_PASSWORD))
            .await
            .map_err(|e| e.to_string())?;
        let create_db: String = sqlx::query_scalar("SELECT format('CREATE DATABASE %I', $1::text)")
            .bind(name)
            .fetch_one(&admin)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::raw_sql(AssertSqlSafe(create_db))
            .execute(&admin)
            .await
            .map_err(|e| e.to_string())?;
        admin.close().await;
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&db.dsn("postgres", ADMIN_PASSWORD))
            .await
            .map_err(|e| e.to_string())?;
        // The DDL also sets cluster-wide roles. Concurrent databases must agree on those tuples.
        let guard = CLUSTER_BOOTSTRAP.lock().await;
        for ddl in [
            CLUSTER_INIT,
            ROLE_PASSWORDS,
            PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        ] {
            sqlx::raw_sql(ddl)
                .execute(&pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        if with_control_plane {
            apply_control_plane_migrations(&pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        for ddl in [baseline, DATA_PLANE_IDEMPOTENCY_DDL_SQL] {
            sqlx::raw_sql(AssertSqlSafe(ddl))
                .execute(&pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        // Combined control/data-plane fixtures boot the production API against this database.
        if with_control_plane {
            aifina_store_pg::sdk_adapters::PgSdkAdapterBundle::apply_schema(&pool)
                .await
                .map_err(|e| e.to_string())?;
        }
        drop(guard);
        Ok((db, pool))
    }
}
