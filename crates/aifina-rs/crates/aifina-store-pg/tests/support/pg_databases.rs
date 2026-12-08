//! Test cases share one server per test binary and clone isolated databases with initialized roles.

use aifina_testkit::TestPg19;
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::OnceLock;
use tokio::sync::OnceCell;

const TEMPLATE: &str = "aifina_test_template";
const SUPERUSER_PASSWORD: &str = "aifina_test_admin";
const CLUSTER_INIT: &str =
    include_str!("../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const ROLE_PASSWORDS: &str = "
    ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw';
    ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw';
    ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw';
    ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw';
    ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";

pub(crate) struct TestDatabases {
    server: &'static TestPg19,
    pub(crate) src_db: &'static str,
}

impl TestDatabases {
    pub(crate) async fn create(
        suite: &'static str,
        src_db: &'static str,
        dst_db: Option<&'static str>,
        initialize_schema: impl AsyncFn(&PgPool) -> Result<(), String>,
    ) -> Result<Self, String> {
        static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
        static INITIALIZED: OnceCell<()> = OnceCell::const_new();
        let server = SERVER
            .get_or_init(|| {
                TestPg19::start_with_settings(
                    suite,
                    TEMPLATE,
                    SUPERUSER_PASSWORD,
                    &["max_connections=200"],
                )
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let fixture = Self { server, src_db };
        INITIALIZED
            .get_or_try_init(|| async {
                let pool = fixture.superuser(TEMPLATE).await?;
                sqlx::raw_sql(CLUSTER_INIT)
                    .execute(&pool)
                    .await
                    .map_err(|e| e.to_string())?;
                sqlx::raw_sql(ROLE_PASSWORDS)
                    .execute(&pool)
                    .await
                    .map_err(|e| e.to_string())?;
                initialize_schema(&pool).await?;
                pool.close().await;
                Ok::<(), String>(())
            })
            .await?;
        let admin = fixture.superuser("postgres").await?;
        for db in std::iter::once(src_db).chain(dst_db) {
            let create: String = sqlx::query_scalar(
                "SELECT format('CREATE DATABASE %I TEMPLATE %I', $1::text, $2::text)",
            )
            .bind(db)
            .bind(TEMPLATE)
            .fetch_one(&admin)
            .await
            .map_err(|e| e.to_string())?;
            sqlx::raw_sql(AssertSqlSafe(create))
                .execute(&admin)
                .await
                .map_err(|e| format!("clone database {db}: {e}"))?;
        }
        admin.close().await;
        Ok(fixture)
    }

    pub(crate) fn dsn(&self, db: &str, user: &str, password: &str) -> String {
        self.server.dsn(db, user, password)
    }

    pub(crate) async fn superuser(&self, db: &str) -> Result<PgPool, String> {
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect(&self.dsn(db, "postgres", SUPERUSER_PASSWORD))
            .await
            .map_err(|e| e.to_string())
    }
}
