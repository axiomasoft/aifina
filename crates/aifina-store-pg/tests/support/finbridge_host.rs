//! A fresh database per settlement case. Rebinding only opens pools and routes.
#[path = "pg_databases.rs"]
mod pg_databases;
use super::{TestResult, metadata_database};
use aifina_core::{ActorKind, TenantCtx};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
    PlacementRouter, PodRoute, PodTierKind, TenantPrologueCtx, begin_write_tx,
};
use aifina_store_sqlite::adapters::finbridge::fixtures::Database;
use pg_databases::TestDatabases;
use sqlx::AssertSqlSafe;
use std::sync::Arc;

pub(super) struct Host {
    pg: TestDatabases,
    pub owner: PgPool,
    pub runtime: PgPool,
    pub ctx: TenantCtx,
    pub bus: PgCommandBus,
    pub query: PgSemanticQuery,
}

impl Host {
    pub(super) async fn fresh(name: &'static str) -> TestResult<Self> {
        let pg = TestDatabases::create("finbridge", name, None, async |_| Ok(())).await?;
        let owner = pg.superuser(pg.src_db).await?;
        // The installer grants a cluster-wide parameter even on distinct clones.
        static DDL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        {
            let _guard = DDL.lock().await;
            metadata_database::apply_dp_ddl(&owner).await?;
        }
        let ctx = TenantCtx {
            org_id: aifina_core::OrgId::generate(),
            tenant_id: aifina_core::TenantId::generate(),
            actor_id: aifina_core::ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: aifina_core::SessionId::generate(),
            active_role_id: "chief_accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: aifina_core::CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        };
        let org = ctx.org_id.to_string();
        metadata_database::seed_pg_org_and_accounts(
            &owner,
            ctx.tenant_id.as_str(),
            &org,
            1,
            "ACTIVE",
            false,
        )
        .await?;

        // The shared release seed switches the organization currency before seeding the catalog.
        FixtureDb::new(&owner, &ctx)
            .execute(
                "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,
            rounding_mode_amount,rounding_mode_price,created_at)
            VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1)
            ON CONFLICT(code) DO NOTHING",
            )
            .await?;
        Self::bind(pg, owner, ctx).await
    }

    pub(super) async fn reopen(self) -> TestResult<Self> {
        self.runtime.close().await;
        self.owner.close().await;
        let owner = self.pg.superuser(self.pg.src_db).await?;
        Self::bind(self.pg, owner, self.ctx).await
    }

    async fn bind(pg: TestDatabases, owner: PgPool, ctx: TenantCtx) -> TestResult<Self> {
        let runtime = PgPool::connect(&pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw")).await?;
        let scoped: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE') AND row_security_active('public.sync_inbox'::regclass)",
    )
    .fetch_one(&runtime)
    .await?;
        assert!(
            scoped,
            "FinBridge bus requires the RLS-constrained application pool"
        );
        let router = Arc::new(PlacementRouter::new_empty());
        router.register_pod_pools("settle", runtime.clone(), runtime.clone());
        router.seed_l1_route(PodRoute {
            org_id: ctx.org_id.to_string(),
            pod_id: "settle".into(),
            db_name: "settle".into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: runtime.clone(),
            ro_pool: runtime.clone(),
        });
        let bus = PgCommandBus::new(router.clone(), Arc::new(PerOrgTokenBucket::new()));

        Ok(Self {
            pg,
            owner,
            runtime,
            ctx,
            bus,
            query: PgSemanticQuery::new(router),
        })
    }
}
pub(super) struct FixtureDb<'a>(&'a PgPool, &'a TenantCtx);
impl<'a> FixtureDb<'a> {
    pub(super) fn new(pool: &'a PgPool, ctx: &'a TenantCtx) -> Self {
        Self(pool, ctx)
    }
}

impl Database for FixtureDb<'_> {
    const PG: bool = true;
    async fn execute(&self, sql: &str) -> TestResult {
        let mut tx = begin_write_tx(
            self.0,
            &TenantPrologueCtx::from_verified_tenant_ctx(self.1, 1, false)?,
        )
        .await?;
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
        Ok(())
    }
    async fn rows(&self, sql: &str) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
            .fetch_all(self.0)
            .await?)
    }
    async fn snapshot(&self, table: &str) -> TestResult<Vec<String>> {
        self.rows(&format!(
            "SELECT to_jsonb(t)::text FROM {table} t ORDER BY 1"
        ))
        .await
    }
}
