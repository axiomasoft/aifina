// Primary document writer, restart lifecycle and populated predecessor shared by both contracts.
use aifina_core::{DocumentId, ProblemDetails, TenantCtx};
use aifina_docs::{ports::PrimaryDocumentRepository, transaction::CqrsRepository};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PgPool, PgSemanticQuery,
    PgStoreError, TenantPrologueCtx, metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    with_pg_tx_hook,
};
use aifina_testkit::{
    TestPg19,
    document_scenario::Call,
    primary_posting_scenario::{evidence::*, *},
};
use journal_host::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
fn pg() -> Res<&'static TestPg19> {
    Ok(PG
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
async fn batch(admin: &PgPool, sql: String) -> Res {
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(admin).await?;
    Ok(())
}
async fn fixture(admin: &PgPool, c: &TenantCtx, sql: String) -> Res {
    let mut tx = begin_write_tx(admin, &scope(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}
struct Runtime<'a> {
    actor: &'a TenantCtx,
    pool: PgPool,
    bus: crate::pg_session::SessionBus,
    reads: PgSemanticQuery,
}
impl<'a> Runtime<'a> {
    async fn start(actor: &'a TenantCtx) -> Res<Self> {
        let (pool, bus, reads) = open(pg()?, &[actor]).await?;
        let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[actor]))?;
        Ok(Self {
            actor,
            pool,
            bus,
            reads,
        })
    }
}
async fn projection(pool: &PgPool, c: &TenantCtx, sql: &str) -> Res<Vec<String>> {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let rows = sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
        .bind(c.org_id.as_str())
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(rows)
}

fn stop_before_commit(org: String, id: String) -> aifina_store_pg::PgTx2Hook {
    Arc::new(move |tx| {
        let (org, id) = (org.clone(), id.clone());
        Box::pin(async move {
            let staged:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM doc_header h JOIN accum_generic_movement m ON m.org_id=h.org_id AND m.recorder_doc_id=h.id WHERE h.org_id=$1 AND h.id=$2 AND h.status='POSTED')")
                    .bind(org).bind(id).fetch_one(tx.conn()).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
            assert!(staged);
            Err(PgStoreError::Metadata(
                ProblemDetails::from_code("aifina.runtime.shutting_down", "before_commit")
                    .with_status(503),
            ))
        })
    })
}

impl Host for Runtime<'_> {
    const MISMATCH: &str = "axioma.idempotency.fingerprint_mismatch";
    const POST_EFFECTS: &str = "SELECT CAST(count(*) AS TEXT) FROM sys_outbox WHERE org_id=$1 AND topic='docs.post_primary'";
    const RECEIPTS: &str = "SELECT id||'|'||idempotency_key||'|'||status||'|'||result_json FROM cmd_receipt WHERE org_id=$1 AND command_type LIKE 'docs.%' ORDER BY 1";
    async fn send(&self, c: Call) -> Reply {
        self.bus
            .dispatch(
                self.actor,
                CommandEnvelope {
                    command_key: c.key.into(),
                    idempotency_key: c.idempotency,
                    payload: c.body,
                },
            )
            .await
            .map(|r| {
                (
                    r.cmd_receipt_id.to_string(),
                    r.idempotency_replayed,
                    r.data["aggregateId"].as_str().unwrap_or_default().into(),
                )
            })
            .map_err(|p| (p.status, p.code, p.detail))
    }
    async fn race(&self, a: Call, b: Call) -> Res<(Reply, Reply)> {
        let peer = Runtime::start(self.actor).await?;
        let barrier = tokio::sync::Barrier::new(2);
        let run = async |host: &Runtime<'_>, c| {
            barrier.wait().await;
            host.send(c).await
        };
        let pair = tokio::join!(run(self, a), run(&peer, b));
        peer.pool.close().await;
        Ok(pair)
    }
    async fn get(&self) -> Res<Value> {
        let repo = CqrsRepository {
            commands: &self.bus,
            queries: &self.reads,
        };
        Ok(serde_json::to_value(
            repo.get(self.actor, &DocumentId::parse(DOC)?)
                .await?
                .ok_or("missing stock")?,
        )?)
    }
    async fn rows(&self, sql: &str) -> Res<Vec<String>> {
        projection(&self.pool, self.actor, sql).await
    }
    async fn interrupt(&self, c: Call) -> Res {
        let org = self.actor.org_id.to_string();
        let id = c.body["docId"].as_str().ok_or("doc")?.to_owned();
        let result = with_pg_tx_hook(stop_before_commit(org, id), self.send(c)).await;
        assert_eq!(
            result,
            Err((
                503,
                "aifina.runtime.shutting_down".into(),
                "before_commit".into()
            ))
        );
        Ok(())
    }
    async fn reopen(&mut self) -> Res {
        self.pool.close().await;
        *self = Runtime::start(self.actor).await?;
        Ok(())
    }
    async fn install(&self) -> Res {
        let admin = PgPool::connect(&pg()?.dsn(DB, "postgres", "metadata_admin")).await?;
        fixture(&admin, self.actor, hook(&self.actor.org_id)?).await?;
        admin.close().await;
        Ok(())
    }
}

const TABLES: &str = "('doc_primary_header','doc_primary_line','doc_primary_cash','doc_advance_invoice_link','doc_line_marking_trace')";
async fn catalog(pool: &PgPool) -> Res<Vec<String>> {
    let runtime:bool=sqlx::query_scalar("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER') AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user").fetch_one(pool).await?;
    assert!(runtime);
    let paired:i64=sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM pg_class c WHERE (relname IN {TABLES} OR relname IN ('cmd_receipt','doc_header','sys_outbox'))
        AND relnamespace='public'::regnamespace
        AND relrowsecurity AND relforcerowsecurity AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid
        AND polname='axg_tenant' AND NOT polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])
        AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid AND polname='axg_scope_select'
        AND polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])"))).fetch_one(pool).await?;
    assert_eq!(paired, 8);
    let keys:Vec<String>=sqlx::query_scalar(AssertSqlSafe(format!("SELECT conrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
        ||'>'||confrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
        FROM pg_constraint WHERE contype='f' AND convalidated AND cardinality(conkey)=2 AND conrelid::regclass::text IN {TABLES} ORDER BY 1"))).fetch_all(pool).await?;
    assert_eq!(keys, PARENTS);
    Ok(sqlx::query_scalar(AssertSqlSafe(format!("WITH graph AS (SELECT oid,relname FROM pg_class WHERE relnamespace='public'::regnamespace AND relname IN {TABLES})
     SELECT concat_ws('|',relname,attname,format_type(atttypid,atttypmod),attnotnull) FROM graph g JOIN pg_attribute ON attrelid=g.oid AND attnum>0 AND NOT attisdropped
     UNION ALL SELECT relname||'|'||pg_get_constraintdef(c.oid) FROM graph g JOIN pg_constraint c ON conrelid=g.oid
     UNION ALL SELECT pg_get_indexdef(indexrelid) FROM graph g JOIN pg_index ON indrelid=g.oid ORDER BY 1"))).fetch_all(pool).await?)
}

async fn upgrade(admin: &PgPool, c: &TenantCtx) -> Res<Vec<String>> {
    const PRIOR: &str = "primary_prior";
    sqlx::raw_sql("CREATE DATABASE primary_prior")
        .execute(admin)
        .await?;
    let old = PgPool::connect(&pg()?.dsn(PRIOR, "postgres", "metadata_admin")).await?;
    for ddl in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        PG19_SDK_BASELINE_TABLES_RLS_SQL,
    ] {
        batch(&old, ddl.to_owned()).await?;
    }
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('doc_primary_cash') IS NULL")
            .fetch_one(&old)
            .await?
    );
    let fixture = seed(&c.org_id);
    let (currency, references) = fixture.split_once(';').ok_or("currency seed")?;
    batch(&old,format!("{currency}; INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
        VALUES('{}',0,'Test','ZZ','RUB','LEGAL_ENTITY','{}',1,'ACTIVE','{{}}');{references}{}",c.org_id,c.tenant_id,history(&c.org_id))).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&old).await?;
    }
    database::seed_pg_org_and_accounts(
        &old,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    old.close().await;
    let (pool, bus, reads) = open_in(pg()?, &[c], PRIOR).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement_in(&pool, &[c], PRIOR))?;
    assert_eq!(projection(&pool, c, GRAPH).await?, ORIGINAL);
    let result = catalog(&pool).await?;
    let view = query(&reads, c, "docs.primary", json!({"id":DOC})).await?;
    assert_eq!(view["lines"][0]["price_scaled_11"], "6100000000000");
    command(&bus, c, stock()?).await?;
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, _) = open_in(pg()?, &[c], PRIOR).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement_in(&pool, &[c], PRIOR))?;
    assert_eq!(command(&bus, c, stock()?).await?, (DOC.into(), true));
    assert_eq!(projection(&pool, c, GRAPH).await?, ORIGINAL);
    pool.close().await;
    Ok(result)
}
