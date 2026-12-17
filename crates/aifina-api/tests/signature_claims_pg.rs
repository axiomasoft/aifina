//! Runtime-role detached evidence through fenced writes, pool restarts and the real PG19 policies.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::TenantCtx;
use aifina_store_pg::{
    self as pg, PerOrgTokenBucket, PgFileCustody, PgPool, TenantPrologueCtx,
    metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    with_pg_custody_context,
};
use aifina_testkit::{
    TestPg19,
    signature_claims_scenario::{Res as TestRes, *},
};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};
#[path = "support/authenticated_http.rs"]
mod http;
#[expect(dead_code, reason = "Use typed ports for full receipts")]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "support/role_tx.rs"]
mod scoped;
use scoped::role_tx;
#[path = "../../aifina-testkit/tests/support/signature_claims.rs"]
mod driver;
#[expect(
    dead_code,
    reason = "Only ordered FK and paired FORCE RLS checks apply"
)]
#[path = "support/tax_predecessor.rs"]
mod prior;
use driver::Host;
const DB: &str = "signature_claims";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();

async fn fixture(pool: &PgPool, c: &TenantCtx, sql: String) -> Res {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut tx = begin_write_tx(pool, &p).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}
async fn read(pool: &PgPool, c: &TenantCtx) -> Res<Vec<Evidence>> {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut tx = begin_read_tx(pool, &p).await?;
    let rows = sqlx::query_as(EVIDENCE)
        .bind(c.org_id.as_str())
        .bind(ENV)
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(rows)
}
async fn catalog(pool: &PgPool) -> Res<Vec<String>> {
    prior::catalog(pool, TABLES, EDGES).await?;
    Ok(sqlx::query_scalar("SELECT concat_ws('|',c.relname,a.attname,format_type(a.atttypid,a.atttypmod),a.attnotnull)
       FROM pg_class c JOIN pg_attribute a ON c.oid=a.attrelid AND a.attnum>0 AND NOT a.attisdropped
       WHERE c.relnamespace='public'::regnamespace AND c.relname=ANY($1)
       UNION ALL SELECT concat_ws('|',c.relname,pg_get_constraintdef(k.oid)) FROM pg_class c JOIN pg_constraint k ON k.conrelid=c.oid
       WHERE c.relnamespace='public'::regnamespace AND c.relname=ANY($1)
       UNION ALL SELECT concat_ws('|',tablename,indexdef) FROM pg_indexes WHERE schemaname='public' AND tablename=ANY($1) ORDER BY 1")
       .bind(TABLES).fetch_all(pool).await?)
}

async fn upgrade(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Res {
    let clean = catalog(admin).await?;
    sqlx::query("CREATE DATABASE signature_history")
        .execute(admin)
        .await?;
    let db = PgPool::connect(&pg.dsn("signature_history", "postgres", "metadata_admin")).await?;
    for ddl in [
        include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        &predecessor(pg::PG19_SDK_BASELINE_TABLES_RLS_SQL, true)?,
        pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&db).await?;
    }
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('public.doc_ukep_challenge') IS NULL")
            .fetch_one(&db)
            .await?
    );
    database::seed_pg_org_and_accounts(
        &db,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    for pass in 0..=2 {
        if pass > 0 {
            database::apply_dp_ddl(&db).await?;
            assert_eq!(catalog(&db).await?, clean);
        }
        let pool =
            PgPool::connect(&pg.dsn("signature_history", "aifina_runtime", "metadata_runtime"))
                .await?;
        if pass == 0 {
            fixture(&pool, c, seed(c, true, "[]") + &history(c, true)).await?;
        }
        evidence(read(&pool, c).await?, false, true)?;
        pool.close().await;
    }
    db.close().await;
    Ok(())
}
async fn isolation(pool: &PgPool, h: &Host<'_>, other: &TenantCtx) -> Res {
    let flags:(String,bool,bool)=sqlx::query_as("SELECT current_user::text,pg_has_role(current_user,'axioma_app','member'),rolbypassrls FROM pg_roles WHERE rolname=current_user").fetch_one(pool).await?;
    assert_eq!(flags, ("aifina_runtime".into(), true, false));
    h.isolated(other).await?;
    let p = TenantPrologueCtx::from_verified_tenant_ctx(other, 1, false)?;
    let mut tx = begin_write_tx(pool, &p).await?;
    let insert = || {
        sqlx::query(
            "INSERT INTO doc_edo_delivery(org_id,id,delivery_key,effect_jcs,state) VALUES($1,'doc_01J00000000000000000000329','control','{}','PENDING')",
        )
    };
    assert_eq!(
        insert()
            .bind(other.org_id.as_str())
            .execute(tx.conn())
            .await?
            .rows_affected(),
        1
    );
    let owner = h.ctx.org_id.as_str();
    for t in TABLES {
        let n: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT count(*) FROM {t} WHERE org_id=$1"
        )))
        .bind(owner)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(n, 0, "{t}");
    }
    assert_eq!(
        sqlx::query("UPDATE local_cades_enhance_queue SET state='PENDING' WHERE org_id=$1")
            .bind(owner)
            .execute(tx.conn())
            .await?
            .rows_affected(),
        0
    );
    let err = insert()
        .bind(owner)
        .execute(tx.conn())
        .await
        .err()
        .ok_or("cross-org insert succeeded")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501")
    );
    tx.rollback().await?;
    Ok(())
}
async fn transport(pg: &TestPg19, c: &TenantCtx) -> Res {
    let (pool, app) = http::open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("chief", "chief_accountant")],
        |s| {
            s.register_human_actor_proof(aifina_ports::HumanActorProof {
                actor_user_id: c.actor_id.clone(),
                session_id: c.session_id.clone(),
                proof_token: "validate".into(),
                issued_at_epoch_seconds: jiff::Timestamp::now().as_second(),
                max_age_seconds: 300,
            })
        },
    )
    .await?;
    for (path, status, code) in [
        (
            format!("/api/v1/edo/envelopes/{ENV}/submit-signature"),
            403,
            "aifina.auth.ai_execution_forbidden",
        ),
        (
            "/api/v1/edo/mchd/validate".into(),
            503,
            "aifina.infra.upstream_unavailable",
        ),
    ] {
        let mut input = serde_json::json!({"envelopeId":ENV});
        if status == 503 {
            input["humanProofToken"] = serde_json::json!("validate");
        }
        let (actual, _, body) = http::http_post_as(
            &app,
            "chief",
            &path,
            &format!("signature-proof-{status}"),
            &input,
        )
        .await?;
        let problem: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(actual.as_u16(), status, "{problem}");
        assert_eq!(problem["code"], code, "{problem}");
        assert_eq!(problem["status"], status);
    }
    drop(app);
    pool.close().await;
    Ok(())
}
async fn exercise(
    pg: &TestPg19,
    admin: &PgPool,
    c: &TenantCtx,
    others: &[&TenantCtx],
    race: bool,
) -> Res {
    let tmp = tempfile::tempdir()?;
    let contexts = [&[c][..], others].concat();
    macro_rules! ports {
        ($pool:ident,$h:ident) => {
            let ($pool, bus, reads) = open(pg, &contexts).await?;
            let bus = pg_session::SessionBus::new(bus, placement(&$pool, &contexts))?;
            let cas = PgFileCustody::new(
                placement(&$pool, &contexts),
                Arc::new(PerOrgTokenBucket::new()),
            );
            let $h = Host {
                ctx: c.clone(),
                bus: &bus,
                query: &reads,
                cas: &cas,
                root: tmp.path(),
                services: Arc::default(),
            };
        };
    }
    let call = {
        ports!(pool, h);
        let refs = provision(c, h.cas, h.root).await?;
        fixture(&pool, c, seed(c, true, &refs)).await?;
        let call = h.challenge().await?;
        if race {
            h.changed(&call, &refs, async |sql| fixture(&pool, c, sql).await)
                .await?;
            sqlx::raw_sql("CREATE FUNCTION interrupt_claim() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'interrupted'; END $$;
            CREATE TRIGGER halt BEFORE INSERT ON local_cades_enhance_queue FOR EACH ROW EXECUTE FUNCTION interrupt_claim()").execute(admin).await?;
            h.interrupted(&call).await?;
            sqlx::raw_sql("DROP TRIGGER halt ON local_cades_enhance_queue;
            CREATE TRIGGER halt BEFORE UPDATE ON local_cades_enhance_queue FOR EACH ROW EXECUTE FUNCTION interrupt_claim()").execute(admin).await?;
        }
        pool.close().await;
        call
    };
    let (claim, ids) = {
        ports!(pool, h);
        let claim = h.claim(call, race).await?;
        let ids = evidence(read(&pool, c).await?, false, false)?;
        if race {
            let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
            let mut tx = begin_read_tx(&pool, &p).await?;
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM doc_mchd_cache WHERE org_id=$1")
                    .bind(c.org_id.as_str())
                    .fetch_one(tx.conn())
                    .await?,
                0
            );
            tx.commit().await?;
            sqlx::raw_sql(
                "DROP TRIGGER halt ON local_cades_enhance_queue; DROP FUNCTION interrupt_claim()",
            )
            .execute(admin)
            .await?;
        }
        pool.close().await;
        (claim, ids)
    };
    let done = {
        ports!(pool, h);
        assert_eq!(evidence(read(&pool, c).await?, false, false)?, ids);
        let done = h.recover(claim, race).await?;
        pool.close().await;
        done
    };
    ports!(pool, h);
    h.finish(&done).await?;
    if race {
        for other in others {
            isolation(&pool, &h, other).await?;
        }
        h.validation(async || {
            let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
            let mut tx = begin_read_tx(&pool, &p).await?;
            let counts = sqlx::query_as(COUNTS)
                .bind(c.org_id.as_str())
                .bind(ENV)
                .fetch_one(tx.conn())
                .await?;
            tx.commit().await?;
            Ok(counts)
        })
        .await?;
    }
    assert_eq!(evidence(read(&pool, c).await?, true, false)?, ids);
    pool.close().await;
    Ok(())
}
#[tokio::test]
async fn serial_and_contended_claims_survive_reopen() -> Res {
    let pg = PG
        .get_or_init(|| TestPg19::start("signatures", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let owner = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = owner.tenant_id.clone();
    let foreign = ctx();
    let serial = ctx();
    let admin = initialize(pg, &[&owner, &sibling, &foreign, &serial]).await?;
    upgrade(pg, &admin, &owner).await?;
    for (c, race) in [(&serial, false), (&owner, true)] {
        with_pg_custody_context(
            c.clone(),
            false,
            exercise(pg, &admin, c, &[&sibling, &foreign], race),
        )
        .await?;
    }
    admin.close().await;
    transport(pg, &owner).await?;
    Ok(())
}
