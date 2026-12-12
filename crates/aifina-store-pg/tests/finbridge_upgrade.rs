//! Exercise the data-plane runner on populated, released PostgreSQL layouts.
#![forbid(unsafe_code)]

#[path = "finbridge_upgrade/evidence.rs"]
mod evidence;
#[path = "support/finbridge_baseline.rs"]
mod finbridge_baseline;
#[path = "finbridge_upgrade/lineage.rs"]
mod lineage;
#[path = "finbridge_upgrade/openings.rs"]
mod openings;
#[path = "finbridge_upgrade/ownership.rs"]
mod ownership;
#[path = "support/pg_databases.rs"]
mod pg_databases;
#[path = "finbridge_upgrade/predecessor.rs"]
mod predecessor;
pub mod support;

use aifina_core::*;
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, TenantPrologueCtx,
    TenantTx, adapters::finbridge::*, apply_data_plane_p23_migrations, begin_write_tx,
};
use aifina_store_sqlite::adapters::finbridge::fixtures;
use evidence::*;
use finbridge_baseline::Installed;
use pg_databases::TestDatabases;
use predecessor::*;
use sqlx::{AssertSqlSafe, PgPool};
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn context() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Service,
        session_id: SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    }
}

fn prologue(ctx: &TenantCtx) -> TenantPrologueCtx {
    TenantPrologueCtx {
        tenant_id: ctx.tenant_id.to_string(),
        org_id: ctx.org_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        active_persona: "builtin.owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    }
}

async fn writer<'a>(pool: &'a PgPool, ctx: &TenantCtx) -> TestResult<TenantTx<'a>> {
    Ok(begin_write_tx(pool, &prologue(ctx)).await?)
}

async fn database(name: &'static str) -> TestResult<TestDatabases> {
    Ok(TestDatabases::create("finbridge-upgrade", name, None, async |_| Ok(())).await?)
}

async fn runtime(pg: &TestDatabases) -> TestResult<PgPool> {
    let app = PgPool::connect(&pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw")).await?;
    let scoped: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE')
         AND bool_and(row_security_active(oid) AND relforcerowsecurity)
         FROM pg_class WHERE relnamespace='public'::regnamespace AND relkind='r'
         AND starts_with(relname,'finbridge_')",
    )
    .fetch_one(&app)
    .await?;
    assert!(scoped);
    Ok(app)
}

// Even on distinct databases the installer grants SET on a cluster-wide
// parameter. Serialize DDL only, leaving application transactions independent.
static DDL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Host {
    pg: TestDatabases,
    layout: Installed,
    admin: PgPool,
    app: PgPool,
    owner: TenantCtx,
    sibling: TenantCtx,
    stranger: TenantCtx,
    primary: Posting,
    peer: Posting,
    secondary: Posting,
}

impl Host {
    async fn deployed(name: &'static str, layout: Installed, conflict: bool) -> TestResult<Self> {
        let pg = database(name).await?;
        let admin = pg.superuser(pg.src_db).await?;
        let archive = layout.baseline()?;
        let guard = DDL.lock().await;
        for ddl in [
            PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
            &archive,
            DATA_PLANE_IDEMPOTENCY_DDL_SQL,
            ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
            ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
        ] {
            sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&admin).await?;
        }
        drop(guard);
        let owner = context();
        let sibling = TenantCtx {
            tenant_id: owner.tenant_id.clone(),
            ..context()
        };
        let stranger = context();
        for c in [&owner, &sibling, &stranger] {
            seed_pg_org_and_accounts(
                &admin,
                c.tenant_id.as_str(),
                c.org_id.as_str(),
                1,
                "ACTIVE",
                false,
            )
            .await?;
        }
        let app = runtime(&pg).await?;
        let mut tx = writer(&app, &owner).await?;
        sqlx::raw_sql(AssertSqlSafe(
            aifina_testkit::journal_fixture::cash_and_receivable_accounts(
                owner.org_id.as_str(),
                "RUB",
            ),
        ))
        .execute(tx.conn())
        .await?;
        let primary = posting(&mut tx, &owner, true).await?;
        let peer = posting(&mut tx, &owner, true).await?;
        let secondary = posting(&mut tx, &owner, true).await?;
        tx.commit().await?;
        sqlx::raw_sql(include_str!(
            "../sql/universal_journal/queries/backfill_deltas.sql"
        ))
        .execute(&admin)
        .await?;
        sqlx::query("UPDATE sys_org_local_epoch SET cdc_capture_on=true WHERE org_id=$1")
            .bind(owner.org_id.as_str())
            .execute(&admin)
            .await?;
        let host = Self {
            pg,
            layout,
            admin,
            app,
            owner,
            sibling,
            stranger,
            primary,
            peer,
            secondary,
        };
        seed(&host, layout, conflict).await?;
        Ok(host)
    }

    async fn reopen(&mut self) -> TestResult {
        self.app.close().await;
        self.admin.close().await;
        self.admin = self.pg.superuser(self.pg.src_db).await?;
        self.app = runtime(&self.pg).await?;
        Ok(())
    }

    async fn upgrade(&mut self, pass: u8) -> TestResult {
        let before = rows(&self.admin).await?;
        let old = catalog(&self.admin).await?;
        self.app.close().await;
        let guard = DDL.lock().await;
        apply_data_plane_p23_migrations(&self.admin).await?;
        drop(guard);
        self.reopen().await?;
        let current = catalog(&self.admin).await?;
        assert_eq!(&current, fresh().await?);
        for item in old
            .iter()
            .filter(|x| x.starts_with("grant:") || x.starts_with("fk:"))
        {
            assert!(current.contains(item), "lost {item}");
        }
        let after = rows(&self.admin).await?;
        for (table, data) in before {
            assert_eq!(after[&table], data, "{table}");
        }
        self.history().await?;
        eprintln!("{} install {pass} and reopen verified", self.pg.src_db);
        Ok(())
    }

    async fn write(&self) -> TestResult<TenantTx<'_>> {
        writer(&self.app, &self.owner).await
    }
}

fn rejected(result: Result<(), ProblemDetails>) {
    assert_eq!(
        result
            .as_ref()
            .err()
            .map(|e| (e.code.as_str(), e.detail.as_str())),
        Some((
            "aifina.finbridge.storage",
            "FinBridge row missing, stale or outside transaction scope"
        )),
        "{result:?}"
    );
}

fn state(result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>, expected: &str) {
    assert_eq!(
        result
            .as_ref()
            .err()
            .and_then(sqlx::Error::as_database_error)
            .and_then(|e| e.code())
            .as_deref(),
        Some(expected),
        "{result:?}"
    );
}
