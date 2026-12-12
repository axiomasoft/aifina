//! Real PG delivery transactions, epoch cutover, and durable custody.
use aifina_core::TenantCtx;
use aifina_store_pg::{
    PerOrgTokenBucket, PgFileCustody, PgPool, PgSemanticQuery, PlacementRouter, TenantPrologueCtx,
    TenantTx, TenantTxPrologue,
    adapters::{ru_tks::PgDeliveryStore, tax},
    begin_read_tx, begin_write_tx, metadata_database as database, with_pg_custody_context,
};
use aifina_testkit::{TestPg19, tks_history::ORG, tks_receipts::*};
use serde_json::json;
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

#[expect(
    dead_code,
    reason = "Use the journal bootstrap and placement helpers for a dedicated relay database"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-testkit/tests/support/tks_recovery.rs"]
mod recovery;
use recovery::{Case, FAULTS, QUEUED, TestResult, outage};

const DB: &str = "receipts";
const FENCED: &str = "axioma.sys.placement_fenced";

#[tokio::test]
async fn takeover_before_send_and_after_lost_response() -> TestResult {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = SERVER
        .get_or_init(|| TestPg19::start("receipts", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let bootstrap = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    for sql in [
        "CREATE DATABASE paused",
        "CREATE DATABASE bare",
        "CREATE DATABASE switched",
        "CREATE DATABASE standby",
    ] {
        sqlx::query(AssertSqlSafe(sql.to_owned()))
            .execute(&bootstrap)
            .await?;
    }
    bootstrap.close().await;
    for db in ["paused", DB, "bare", "switched", "standby"] {
        let case = Case::new()?;
        with_pg_custody_context(case.ctx.to_owned(), false, Box::pin(run(&case, pg, db))).await?;
    }
    Ok(())
}

struct Writer {
    pool: PgPool,
    router: Arc<PlacementRouter>,
    admission: Arc<PerOrgTokenBucket>,
    vault: PgFileCustody,
    ctx: TenantPrologueCtx,
}

impl Writer {
    async fn open(pg: &TestPg19, db: &str, c: &TenantCtx, epoch: i64) -> TestResult<Self> {
        let pool = PgPool::connect(&pg.dsn(db, "aifina_runtime", "metadata_runtime")).await?;
        let router = journal_host::placement_in(&pool, &[c], db);
        let ctx = TenantPrologueCtx::from_verified_tenant_ctx(c, epoch, false)?;
        // Validate the new route with both the organization and local epoch guards.
        let mut tx = begin_write_tx(&pool, &ctx).await?;
        let verified: i64 = sqlx::query_scalar(
            "SELECT placement_epoch FROM core_organization WHERE id=$1 AND tenant_account_id=$2",
        )
        .bind(ORG)
        .bind(c.tenant_id.as_str())
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(verified, epoch);
        tx.commit().await?;
        let mut route = router.resolve(ORG).await?;
        route.placement_epoch = verified;
        router.seed_l1_route(route);
        let admission = Arc::new(PerOrgTokenBucket::new());
        let vault = PgFileCustody::new(Arc::clone(&router), Arc::clone(&admission));
        Ok(Self {
            pool,
            router,
            admission,
            vault,
            ctx,
        })
    }

    fn store(&self) -> PgDeliveryStore<'_> {
        PgDeliveryStore(&self.router, &self.admission)
    }

    async fn verify(&self, delivered: bool) -> TestResult<Option<String>> {
        let mut tx = begin_read_tx(&self.pool, &self.ctx).await?;
        for (sql, expect) in evidence(delivered) {
            let actual: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_all(tx.conn())
                .await?;
            assert_eq!(actual, expect);
        }
        let event: Option<String> = sqlx::query_scalar(
            "SELECT event_id FROM sys_outbox WHERE org_id=$1 AND topic='ru.tks.pdo'",
        )
        .bind(ORG)
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(event)
    }

    async fn close(self) -> TestResult {
        self.pool.close().await;
        Ok(())
    }
}

async fn run(case: &Case, pg: &TestPg19, db: &'static str) -> TestResult {
    let c = &case.ctx;
    let admin = journal_host::initialize_in(pg, &[c], db).await?;
    let (global, rows) = filing(true)?;
    sqlx::raw_sql(AssertSqlSafe(global)).execute(&admin).await?;
    let open = |epoch| Writer::open(pg, db, c, epoch);
    let old = open(1).await?;
    let mut tx = begin_write_tx(&old.pool, &old.ctx).await?;
    sqlx::raw_sql(AssertSqlSafe(rows))
        .execute(tx.conn())
        .await?;
    let (approval, body) = case.approved()?;
    let response = approval
        .run(tax::command(
            tx.conn(),
            c,
            "ru.tks.submit",
            &body,
            "approved-return-731",
            CLAIM_AT,
        ))
        .await?;
    assert_eq!(response, QUEUED);
    tx.commit().await?;
    if !matches!(db, DB | "paused") {
        let provider = case.outage(&old.store(), db).await?;
        old.close().await?;
        admin.close().await;
        let new = open(1).await?;
        case.resume(&new.store(), &new.vault, &provider).await?;
        let mut tx = begin_read_tx(&new.pool, &new.ctx).await?;
        let actual: String = sqlx::query_scalar(outage::STATE)
            .bind(ORG)
            .bind(ID)
            .fetch_one(tx.conn())
            .await?;
        assert_eq!(actual, outage::expected(db));
        tx.commit().await?;
        return new.close().await;
    }
    let accepted = db == DB;
    let winner = case.race(&old.store()).await?;
    old.verify(false).await?;
    if accepted {
        case.send(
            &old.store(),
            winner,
            503,
            "aifina.infra.upstream_unavailable",
        )
        .await?;
        promote(&admin, &old, c).await?;
    } else {
        promote(&admin, &old, c).await?;
        case.send(&old.store(), winner, 503, FENCED).await?;
    }
    // A rejection invalidates the L1 hint. Present the stale route anew for
    // each probe so both claim and ACK must pass the database fence.
    let stale = journal_host::placement_in(&old.pool, &[c], db)
        .resolve(ORG)
        .await?;
    case.fenced(
        || {
            old.router.seed_l1_route(stale.to_owned());
            old.store()
        },
        503,
        FENCED,
    )
    .await?;
    old.close().await?;
    let current = open(2).await?;
    current.verify(false).await?;
    if !accepted {
        case.unresolved(&current.store(), &current.vault).await?;
        current.verify(false).await?;
        current.close().await?;
        admin.close().await;
        return Ok(());
    }

    case.invalid_receipts(&current.store()).await?;
    current.verify(false).await?;
    faults(case, &current, &admin).await?;
    current.close().await?;
    admin.close().await;

    let next = open(2).await?;
    next.verify(false).await?;
    case.reconcile(&next.store(), &next.vault).await?;
    let original = next.verify(true).await?.ok_or("missing receipt")?;
    next.close().await?;

    let final_writer = open(2).await?;
    case.replay(&final_writer.store(), &final_writer.vault)
        .await?;
    assert_eq!(final_writer.verify(true).await?, Some(original));
    let query = PgSemanticQuery::new(Arc::clone(&final_writer.router));
    let receipt = journal_host::query(&query, c, "ru.tks.pdo", json!({"submissionId":ID})).await?;
    assert_eq!(aifina_core::canonicalize_jcs_string(&receipt)?, PDO);
    final_writer.close().await
}

async fn promote(admin: &PgPool, old: &Writer, c: &TenantCtx) -> TestResult {
    let next = TenantPrologueCtx::from_verified_tenant_ctx(c, 2, false)?;
    let mut control = TenantTx::begin_migration_control(admin, next).await?;
    sqlx::query("SET LOCAL ROLE aifina_migrator")
        .execute(control.conn())
        .await?;
    sqlx::query("SELECT axioma.promote_org_local_epoch($1,2,$2)")
        .bind(ORG)
        .bind(ACK_AT)
        .execute(control.conn())
        .await?;
    control.commit().await?;
    let mut stale = TenantTx::begin(&old.pool, TenantTxPrologue::write(old.ctx.to_owned())).await?;
    let e = sqlx::query("SELECT axioma.assert_write_admission($1)")
        .bind(ORG)
        .execute(stale.conn())
        .await
        .err()
        .ok_or("admitted a stale epoch")?;
    let db = e.as_database_error().ok_or("driver failure")?;
    assert_eq!(db.code().as_deref(), Some("55000"));
    assert!(db.message().starts_with("AXIOMA_PLACEMENT_FENCED:"), "{e}");
    stale.rollback().await?;
    Ok(())
}

// Suppress exactly one statement. The preceding writes must roll back even
// when the database reports success with zero affected rows.
async fn faults(case: &Case, w: &Writer, admin: &PgPool) -> TestResult {
    sqlx::raw_sql("CREATE FUNCTION suppress_ack() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$")
        .execute(admin).await?;
    for (table, action, detail) in FAULTS {
        let sql = format!(
            "CREATE TRIGGER suppress_ack BEFORE {action} ON {table} FOR EACH ROW EXECUTE FUNCTION suppress_ack()"
        );
        sqlx::query(AssertSqlSafe(sql)).execute(admin).await?;
        case.fault(&w.store(), &w.vault, action, detail).await?;
        w.verify(false).await?;
        sqlx::query(AssertSqlSafe(format!(
            "DROP TRIGGER suppress_ack ON {table}"
        )))
        .execute(admin)
        .await?;
    }
    Ok(())
}
