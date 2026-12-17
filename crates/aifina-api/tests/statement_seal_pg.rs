//! Runtime-role annual evidence, interrupted custody, concurrent approval and restart.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::TenantCtx;
use aifina_ports::CommandBus;
use aifina_store_pg::{
    PerOrgTokenBucket, PgFileCustody, PgPool, TenantPrologueCtx, metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    with_pg_custody_context,
};
use aifina_testkit::{TestPg19, statement_seal_scenario as s};
use s::{EDGES, ID, Res as TestRes, TABLES};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

#[path = "support/authenticated_http.rs"]
mod http;
#[expect(dead_code, reason = "typed ports preserve receipt identities")]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
#[path = "support/role_tx.rs"]
mod scoped;
use scoped::role_tx;
#[expect(
    dead_code,
    reason = "only the frozen catalog and paired policy checks apply"
)]
#[path = "support/tax_predecessor.rs"]
mod prior;

const DB: &str = "statement_annual";

async fn read(pool: &PgPool, c: &TenantCtx) -> TestRes<Vec<s::Evidence>> {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut tx = begin_read_tx(pool, &p).await?;
    let rows = sqlx::query_as(s::SNAPSHOT)
        .bind(c.org_id.as_str())
        .bind(ID)
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(rows)
}

async fn fixture(pool: &PgPool, c: &TenantCtx, sql: String) -> TestRes {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut tx = begin_write_tx(pool, &p).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}

async fn upgrade(pg: &TestPg19, admin: &PgPool) -> TestRes {
    let name = "statement_history";
    sqlx::query("CREATE DATABASE statement_history")
        .execute(admin)
        .await?;
    let (pool, [c, _, _]) = prior::seed(&pg.dsn(name, "postgres", "metadata_admin")).await?;
    fixture(&pool, &c, s::predecessor(&c, true)).await?;
    for pass in 0..=2 {
        if pass > 0 {
            // Frozen journal tables predate columns referenced by current baseline indexes.
            if pass == 1 {
                aifina_store_pg::apply_data_plane_p23_migrations(&pool).await?;
            }
            database::apply_dp_ddl(&pool).await?;
        }
        let runtime = PgPool::connect(&pg.dsn(name, "aifina_runtime", "metadata_runtime")).await?;
        let mut rows = read(&runtime, &c).await?;
        assert_eq!(rows.len(), 1);
        s::history(rows.remove(0));
        if pass > 0 {
            prior::catalog(&pool, TABLES, EDGES).await?;
        }
        runtime.close().await;
    }
    pool.close().await;
    Ok(())
}

async fn isolation(pool: &PgPool, c: &TenantCtx, other: &[TenantCtx]) -> TestRes {
    let flags:(String,bool,bool)=sqlx::query_as("SELECT current_user::text,pg_has_role(current_user,'axioma_app','member'),rolbypassrls FROM pg_roles WHERE rolname=current_user").fetch_one(pool).await?;
    assert_eq!(flags, ("aifina_runtime".into(), true, false));
    for denied in other {
        let p = TenantPrologueCtx::from_verified_tenant_ctx(denied, 1, false)?;
        let mut read = begin_read_tx(pool, &p).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT id FROM core_organization WHERE id=$1")
                .bind(denied.org_id.as_str())
                .fetch_one(read.conn())
                .await?,
            denied.org_id.as_str()
        );
        for table in TABLES {
            let count = sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE org_id=$1"
            )))
            .bind(c.org_id.as_str())
            .fetch_one(read.conn())
            .await?;
            assert_eq!(count, 0);
        }
        read.commit().await?;
        let mut tx = begin_write_tx(pool, &p).await?;
        let insert = || {
            sqlx::query(
                "INSERT INTO tax_return_file(id,org_id,snapshot_id,encoding,content_sha256,payload) VALUES('tax_01J00000000000000000000889',$1,$2,'windows-1251',repeat('1',64),decode('61','hex'))",
            )
        };
        assert_eq!(
            insert()
                .bind(denied.org_id.as_str())
                .bind(ID)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        let err = insert()
            .bind(c.org_id.as_str())
            .bind(ID)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign write accepted")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{err}"
        );
        tx.rollback().await?;
    }
    Ok(())
}

async fn terminal_http(pg: &TestPg19, c: &TenantCtx) -> TestRes {
    let (pool, app) = http::open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("chief", "chief_accountant")],
        |state| {
            state.register_human_actor_proof(aifina_ports::HumanActorProof {
                actor_user_id: c.actor_id.clone(),
                session_id: c.session_id.clone(),
                proof_token: "annual-approval".into(),
                issued_at_epoch_seconds: jiff::Timestamp::now().as_second(),
                max_age_seconds: 300,
            })
        },
    )
    .await?;
    let (status, _, bytes) = http::http_post_as(
        &app,
        "chief",
        "/api/v1/metadata/commands/ledger.period.reopen",
        "terminal-annual-reopen",
        &s::reopen().body,
    )
    .await?;
    assert_eq!(status.as_u16(), 403);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes)?["code"],
        "aifina.auth.ai_execution_forbidden"
    );
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let req = axum::http::Request::post("/api/v1/metadata/commands/ledger.period.reopen")
        .header("Authorization", "Bearer chief")
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "terminal-annual-reopen-proven")
        .header("X-Human-Actor-Proof", "annual-approval")
        .body(axum::body::Body::from(
            aifina_core::canonicalize_jcs_string(&s::reopen().body)?,
        ))?;
    let response = app.clone().oneshot(req).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    assert_eq!(status.as_u16(), 409, "{}", String::from_utf8_lossy(&bytes));
    let problem: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(problem["code"], "aifina.ledger.sealed_bfo_immutable");
    drop(app);
    pool.close().await;
    Ok(())
}

async fn annual(pg: &TestPg19, name: &str, full: bool, race: bool) -> TestRes<s::Evidence> {
    let c = ctx();
    let mut others = [ctx(), ctx()];
    others[0].tenant_id = c.tenant_id.clone();
    let contexts = [&c, &others[0], &others[1]];
    let admin = if name == DB {
        let admin = initialize(pg, &contexts).await?;
        for db in ["statement_simple", "statement_serial"] {
            sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {db}")))
                .execute(&admin)
                .await?;
        }
        admin
    } else {
        initialize_in(pg, &contexts, name).await?
    };
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING").execute(&admin).await?;
    prior::catalog(&admin, TABLES, EDGES).await?;
    fixture(&admin, &c, s::seed(&c, true, full)?).await?;
    let open_host = async || -> TestRes<_> {
        let (pool, bus, q) = if name == DB {
            open(pg, &contexts).await
        } else {
            open_in(pg, &contexts, name).await
        }?;
        let bus = pg_session::SessionBus::new(bus, placement_in(&pool, &contexts, name))?;
        Ok((pool, bus, q))
    };
    let vault = |pool: &PgPool| {
        PgFileCustody::new(
            placement_in(pool, &contexts, name),
            Arc::new(PerOrgTokenBucket::new()),
        )
    };
    if race {
        let (pool, bus, q) = open_host().await?;
        let cas = vault(&pool);
        with_pg_custody_context(
            c.clone(),
            false,
            s::interrupt(&c, &bus, &cas, full, "aifina.resource.not_found"),
        )
        .await?;
        if full {
            with_pg_custody_context(c.clone(), false, s::recover(&c, &cas, full)).await?;
            sqlx::raw_sql("CREATE FUNCTION interrupt_file() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'interrupted annual file'; END $$; CREATE TRIGGER interrupt_file BEFORE INSERT ON tax_return_file FOR EACH ROW EXECUTE FUNCTION interrupt_file()").execute(&admin).await?;
            s::rollback(&c, &bus).await?;
            sqlx::raw_sql(
                "DROP TRIGGER interrupt_file ON tax_return_file; DROP FUNCTION interrupt_file()",
            )
            .execute(&admin)
            .await?;
        }
        let p = TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
        let mut tx = begin_read_tx(&pool, &p).await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM tax_return_snapshot WHERE org_id=$1"
            )
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?,
            0
        );
        tx.commit().await?;
        drop((bus, q, cas));
        pool.close().await;
    }
    admin.close().await;
    let (pool, bus, q) = open_host().await?;
    let cas = vault(&pool);
    with_pg_custody_context(c.clone(), false, s::recover(&c, &cas, full)).await?;
    let rt = tokio::runtime::Handle::current();
    let receipts = s::commit(&c, full, race, |ctx, cmd| {
        rt.block_on(bus.dispatch(ctx, cmd))
    })?;
    drop((bus, q, cas));
    pool.close().await;
    let (pool, bus, q) = open_host().await?;
    let cas = vault(&pool);
    let mut rows = read(&pool, &c).await?;
    assert_eq!(rows.len(), 1);
    let ev = rows.remove(0);
    with_pg_custody_context(
        c.clone(),
        false,
        s::evidence(&c, &cas, full, &ev, "aifina.archive.legal_hold_locked"),
    )
    .await?;
    s::replay(&c, &bus, &q, &others, full, &receipts).await?;
    if name == DB {
        terminal_http(pg, &c).await?;
    }
    isolation(&pool, &c, &others).await?;
    let p = TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
    let mut tx = begin_read_tx(&pool, &p).await?;
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND lock_status='BFO_APPROVED_SEALED' AND lock_epoch=4").bind(c.org_id.as_str()).fetch_one(tx.conn()).await?,12);
    tx.commit().await?;
    assert_eq!(read(&pool, &c).await?, std::slice::from_ref(&ev));
    drop((bus, q, cas));
    pool.close().await;
    Ok(ev)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn custody_restart_and_terminal_seal() -> TestRes {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let raced = Box::pin(annual(pg, DB, true, true)).await?;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    upgrade(pg, &admin).await?;
    admin.close().await;
    let serial = Box::pin(annual(pg, "statement_serial", true, false)).await?;
    assert_eq!(serial.1, raced.1);
    assert_eq!(serial.3, raced.3);
    Box::pin(annual(pg, "statement_simple", false, true)).await?;
    Ok(())
}
