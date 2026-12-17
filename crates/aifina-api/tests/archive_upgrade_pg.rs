//! Runtime-role upgrade, competing seal and retention writes, and cold replay.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg::{
    metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    *,
};
use aifina_testkit::{
    TestPg19,
    archive_evidence_scenario::SCHEDULE,
    archive_retention_scenario::{LOCKED, LONG, PARENTS, PREDECESSOR, Res, VIEW},
    archive_upgrade_scenario::*,
    ocr_attachment_scenario::send,
};
use journal_host::*;
use licensed_bus::{activate_license, licensed_bus};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

const DB: &str = "archive_upgrade";
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}

async fn schema(pool: &PgPool) -> Res<Vec<String>> {
    let runtime: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')
        AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(pool)
    .await?;
    assert!(runtime);
    let count:i64=sqlx::query_scalar(
        "SELECT count(*) FROM pg_class t WHERE relname IN
        ('doc_archive_manifest','doc_archive_artifact','doc_archive_evidence','custody_blob')
        AND relrowsecurity AND relforcerowsecurity AND
        (SELECT count(*) FROM pg_policy p WHERE p.polrelid=t.oid AND p.polroles=ARRAY['axioma_app'::regrole::oid]
        AND ((polname='axg_tenant' AND NOT polpermissive AND polcmd='*') OR
        (polpermissive AND polname IN ('axg_scope_select','axg_scope_insert','axg_scope_update','axg_scope_delete'))))=5"
    ).fetch_one(pool).await?;
    assert_eq!(count, 4);
    let mut keys:Vec<String>=sqlx::query_scalar(
        "SELECT conrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
        ||'>'||confrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
        FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid::regclass::text IN
        ('doc_archive_manifest','doc_archive_artifact','doc_archive_evidence')"
    ).fetch_all(pool).await?;
    keys.sort();
    assert_eq!(keys, PARENTS);
    Ok(sqlx::query_scalar(
        "SELECT conrelid::regclass::text||pg_get_constraintdef(oid)
        FROM pg_constraint WHERE conrelid::regclass::text LIKE 'doc_archive_%'
        UNION ALL SELECT tgrelid::regclass::text||pg_get_triggerdef(oid)
        FROM pg_trigger WHERE NOT tgisinternal AND tgrelid::regclass::text LIKE 'doc_archive_%'
        ORDER BY 1",
    )
    .fetch_all(pool)
    .await?)
}

async fn check_original(pool: &PgPool, c: &TenantCtx) -> Res {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    original(
        sqlx::query_as(ORIGINAL)
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?,
    )?;
    tx.commit().await?;
    Ok(())
}

async fn upgrade(pg: &TestPg19, all: [&TenantCtx; 3]) -> Res<Vec<String>> {
    let admin = initialize(pg, &all).await?;
    let (pool, _, _) = open(pg, &all).await?;
    let clean = schema(&pool).await?;
    sqlx::raw_sql(PREDECESSOR).execute(&admin).await?;
    for c in all {
        let mut tx = begin_write_tx(&admin, &scope(c)?).await?;
        sqlx::raw_sql(AssertSqlSafe(predecessor(
            c,
            c.org_id == all[0].org_id,
            true,
        )?))
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        check_original(&pool, c).await?;
    }
    // Exercise the generated upgrade before the full baseline can recreate these tables.
    aifina_store_pg::adapters::tax::migrate(&admin).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        assert_eq!(schema(&pool).await?, clean);
        for c in all {
            check_original(&pool, c).await?;
        }
    }
    admin.close().await;
    pool.close().await;
    Ok(clean)
}

async fn cut(bus: &crate::pg_session::SessionBus, c: &TenantCtx) -> Res {
    let org = c.org_id.to_string();
    let hook: PgTx2Hook = Arc::new(move |tx| {
        let org = org.clone();
        Box::pin(async move {
            let staged: (i64, i64, i64, i64, i64) = sqlx::query_as(COUNTS)
                .bind(org)
                .fetch_one(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            assert_eq!(staged, (1, 2, 0, 2, 1));
            Err(PgStoreError::Metadata(
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "cut after archive scheduling",
                )
                .with_status(503),
            ))
        })
    });
    let outcome = with_pg_tx_hook(hook, send(bus, c, &initial())).await;
    denied(outcome, 503, "aifina.infra.upstream_unavailable")
}

async fn snapshot(pool: &PgPool, c: &TenantCtx, until: &str) -> Res<Vec<Record>> {
    check_original(pool, c).await?;
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let org = c.org_id.as_str();
    let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(COUNTS)
        .bind(org)
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(counts, (1, 2, 0, 2, 1));
    let rows = sqlx::query_as::<_, Record>(RECORDS)
        .bind(org)
        .fetch_all(tx.conn())
        .await?;
    records(&rows, until)?;
    let digest: String = sqlx::query_scalar(
        "SELECT encode(manifest_blake3,'hex') FROM doc_archive_manifest WHERE org_id=$1 AND id=$2",
    )
    .bind(org)
    .bind(LONG)
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(digest, DIGEST);
    let jobs = sqlx::query_as(SCHEDULE)
        .bind(org)
        .fetch_all(tx.conn())
        .await?;
    schedule(jobs, &rows[1].0)?;
    tx.commit().await?;
    Ok(rows)
}

fn state(e: sqlx::Error, expected: &str) {
    assert_eq!(
        e.as_database_error().and_then(|d| d.code()).as_deref(),
        Some(expected),
        "{e}"
    );
}

async fn guards(pool: &PgPool, all: [&TenantCtx; 3], before: &[Record]) -> Res {
    let [owner, sibling, foreign] = all;
    for c in [sibling, foreign] {
        let mut tx = begin_write_tx(pool, &scope(c)?).await?;
        let visible: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM doc_archive_manifest WHERE org_id=$1 AND id=$2",
        )
        .bind(owner.org_id.as_str())
        .bind(LONG)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(visible, 0);
        let rows = sqlx::query(
            "UPDATE doc_archive_manifest SET retain_until=NULL WHERE org_id=$1 AND id=$2",
        )
        .bind(owner.org_id.as_str())
        .bind(LONG)
        .execute(tx.conn())
        .await?;
        assert_eq!(rows.rows_affected(), 0);
        let e=sqlx::query("INSERT INTO doc_archive_evidence(org_id,id,artifact_id,cades_signature_id,evidence_seq,cms_der,restamped_at_ms)
            VALUES($1,'evd_01J00000000000000000000001',$2,'doc_01J00000000000000000000090',1,decode('01','hex'),1000)")
            .bind(owner.org_id.as_str()).bind(&before[1].0).execute(tx.conn()).await.err().ok_or("RLS admitted a foreign artifact")?;
        state(e, "42501");
        tx.rollback().await?;
        assert_eq!(snapshot(pool, owner, "2101-12-31").await?, before);
    }
    let mut tx = begin_write_tx(pool, &scope(owner)?).await?;
    let e = sqlx::query(
        "UPDATE doc_archive_manifest SET retain_until='2032-12-31' WHERE org_id=$1 AND id=$2",
    )
    .bind(owner.org_id.as_str())
    .bind(LONG)
    .execute(tx.conn())
    .await
    .err()
    .ok_or("retention shortened")?;
    state(e, "55000");
    tx.rollback().await?;
    Ok(())
}

async fn transport(pg: &TestPg19, c: &TenantCtx) -> Res {
    let (pool, app) = http::open_http_host(
        pg,
        DB,
        c,
        placement,
        licensed_bus,
        &[("chief", "chief_accountant")],
        |_| {},
    )
    .await?;
    for (tag, payload, status, code) in [
        (
            "replace",
            json!({"retentionRule":"FIVE_YEARS"}),
            423,
            LOCKED,
        ),
        (
            "stale",
            json!({"expectedRetainUntil":"2032-12-31","retentionRule":"OPEN_HOLD"}),
            409,
            CONFLICT,
        ),
        (
            "short",
            json!({"expectedRetainUntil":"2101-12-31","retentionRule":"FIVE_YEARS"}),
            423,
            LOCKED,
        ),
    ] {
        let (actual, _, raw) = http::http_post_as(
            &app,
            "chief",
            &format!("/api/v1/docs/archive/{LONG}/seal"),
            &format!("archive-http-{tag}"),
            &payload,
        )
        .await?;
        let problem: Value = serde_json::from_slice(&raw)?;
        assert_eq!(actual.as_u16(), status, "{problem}");
        assert_eq!(problem["code"], code);
        assert_eq!(problem["status"], status);
        assert_eq!(raw, canonicalize_jcs_bytes(&problem)?);
    }
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn runtime_archive_upgrade_and_replay() -> Res {
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = PG
        .get_or_init(|| TestPg19::start("archive-upgrade", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let (owner, mut sibling, foreign) = (ctx(), ctx(), ctx());
    sibling.tenant_id = owner.tenant_id.clone();
    let all = [&owner, &sibling, &foreign];
    let clean = upgrade(pg, all).await?;
    let start = async || -> Res<_> {
        let (pool, bus, q) = open(pg, &all).await?;
        let bus = pg_session::SessionBus::new(bus, placement(&pool, &all))?;
        assert_eq!(schema(&pool).await?, clean);
        Ok((pool, bus, q))
    };
    let (pool, bus, _) = start().await?;
    for c in all {
        activate_license(&bus, c, 42).await?;
    }
    cut(&bus, &owner).await?;
    pool.close().await;
    let (pool, bus, q) = start().await?;
    let mut tx = begin_read_tx(&pool, &scope(&owner)?).await?;
    let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(COUNTS)
        .bind(owner.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(counts, (0, 0, 0, 0, 0));
    tx.commit().await?;
    serial(&bus, &q, &sibling).await?;
    independent(&bus, &q, &foreign).await?;
    let gate = tokio::sync::Barrier::new(2);
    let r = concurrent(&bus, &q, &owner, async |call| {
        let mut writer = owner.clone();
        writer.session_id = aifina_core::SessionId::generate();
        gate.wait().await;
        Ok(send(&bus, &writer, &call).await)
    })
    .await?;
    let before = snapshot(&pool, &owner, "2101-12-31").await?;
    snapshot(&pool, &sibling, "2101-12-31").await?;
    snapshot(&pool, &foreign, "2032-12-31").await?;
    pool.close().await;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
    }
    admin.close().await;
    let (pool, bus, q) = start().await?;
    replay(&bus, &q, &owner, &r).await?;
    let page = query(&q, &owner, VIEW, json!({"id":LONG})).await?;
    assert_eq!(page["documentId"], LONG);
    let cas = PgFileCustody::new(placement(&pool, &all), Arc::new(PerOrgTokenBucket::new()));
    for c in all {
        with_pg_custody_context(
            c.clone(),
            false,
            content(&cas, &c.org_id, c.org_id != foreign.org_id),
        )
        .await?;
    }
    transport(pg, &owner).await?;
    guards(&pool, all, &before).await?;
    assert_eq!(snapshot(&pool, &owner, "2101-12-31").await?, before);
    snapshot(&pool, &foreign, "2032-12-31").await?;
    isolation(&bus, &q, &owner, [&sibling, &foreign]).await?;
    for c in all {
        let mut tx = begin_read_tx(&pool, &scope(c)?).await?;
        let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(FINAL)
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?;
        assert_eq!(counts, (2, 4, 0, 4, 1));
        tx.commit().await?;
    }
    pool.close().await;
    Ok(())
}
