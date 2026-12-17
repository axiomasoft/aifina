//! Populated approval journal upgrades, tenant guards and production confirmation receipts.
#![forbid(unsafe_code)]
#[path = "support/actor_seats.rs"]
mod actor_seats;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx, begin_write_tx, metadata_database as database,
};
use aifina_store_sqlite::adapters::agent_events::{self, EVENT, RUN, SESSION};
use aifina_testkit::TestPg19;
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
#[path = "approval_restart/conformance.rs"]
mod conformance;
#[path = "approval_restart/decision.rs"]
mod decision;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "approval_restart/posting.rs"]
mod posting;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const DB: &str = "approval_journal";
static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();

async fn write<'a>(pool: &'a PgPool, c: &TenantCtx) -> Test<TenantTx<'a>> {
    let verified = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    Ok(begin_write_tx(pool, &verified).await?)
}

async fn catalog(pool: &PgPool) -> Test<Vec<String>> {
    let mut keys = vec![];
    for table in [
        "agt_session",
        "agt_run",
        "agt_confirmation_tokens",
        "agt_events",
    ] {
        let flags:(bool,bool,bool,bool,bool,bool,bool,bool)=sqlx::query_as(
        "SELECT relrowsecurity AND relforcerowsecurity,has_table_privilege('axioma_app',oid,'SELECT'),
        has_table_privilege('axioma_app',oid,'INSERT'),has_table_privilege('axioma_app',oid,'UPDATE'),
        has_table_privilege('axioma_app',oid,'DELETE'),
        EXISTS(SELECT FROM pg_policies WHERE tablename=$1 AND policyname='axg_tenant' AND permissive='RESTRICTIVE'
            AND cmd='ALL' AND roles=ARRAY['axioma_app']::name[] AND qual LIKE '%org_id%current_org_id%' AND with_check LIKE '%org_id%current_org_id%'),
        EXISTS(SELECT FROM pg_policies WHERE tablename=$1 AND policyname='axg_scope_select' AND permissive='PERMISSIVE'
            AND roles=ARRAY['axioma_app']::name[] AND qual LIKE '%current_actor_id%'),
        EXISTS(SELECT FROM pg_policies WHERE tablename=$1 AND policyname='axg_scope_insert'
            AND roles=ARRAY['axioma_app']::name[] AND with_check LIKE '%current_active_persona%')
        FROM pg_class WHERE oid=to_regclass($1)").bind(table).fetch_one(pool).await?;
        let mutable = table != "agt_events";
        assert_eq!(
            flags,
            (true, true, true, mutable, mutable, true, true, true),
            "{table}"
        );
        keys.extend(sqlx::query_scalar::<_,String>("SELECT conrelid::regclass::text || ':' || pg_get_constraintdef(oid)
            FROM pg_constraint WHERE conrelid=to_regclass($1) AND contype='f' AND convalidated ORDER BY 1").bind(table).fetch_all(pool).await?);
    }
    assert_eq!(keys.len(), 5);
    assert!(keys.iter().any(|k|k=="agt_events:FOREIGN KEY (org_id, run_id, confirmation_id) REFERENCES agt_confirmation_tokens(org_id, run_id, id)"),"{keys:?}");
    Ok(keys)
}

async fn seed(pool: &PgPool, c: &TenantCtx, id: &str) -> Test {
    let org = c.org_id.as_str();
    let actor = c.actor_id.as_str();
    let session = c.session_id.as_str();
    let mut tx = write(pool, c).await?;
    sqlx::query(SESSION)
        .bind(org)
        .bind(session)
        .bind(actor)
        .bind(11_i64)
        .execute(tx.conn())
        .await?;
    let run = sqlx::query(RUN)
        .bind(org)
        .bind(id)
        .bind(session)
        .bind(12_i64)
        .bind(actor)
        .execute(tx.conn())
        .await?;
    assert_eq!(run.rows_affected(), 1);
    sqlx::query(EVENT)
        .bind(org)
        .bind(id)
        .bind("journal")
        .bind(13_i64)
        .bind(r#"{"key":1}"#)
        .bind(r#"{"count":3}"#)
        .bind("{}")
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn history(pool: &PgPool, c: &TenantCtx, id: &str, taint: bool) -> Test {
    let mut tx = write(pool, c).await?;
    let count: i64 = sqlx::query_scalar(include_str!("approval_restart/history.sql"))
        .bind(c.org_id.as_str())
        .bind(c.actor_id.as_str())
        .bind(c.session_id.as_str())
        .bind(taint)
        .bind(id)
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(count, 1);
    tx.commit().await?;
    Ok(())
}
fn sqlstate(err: sqlx::Error, code: &str) {
    assert_eq!(
        err.as_database_error().and_then(|d| d.code()).as_deref(),
        Some(code),
        "{err}"
    );
}

async fn isolation(pool: &PgPool, owner: &TenantCtx, other: &TenantCtx) -> Test {
    let mut tx = write(pool, other).await?;
    let role:(String,bool,bool)=sqlx::query_as("SELECT current_user::text,pg_has_role(current_user,'axioma_app','USAGE'),rolbypassrls FROM pg_roles WHERE rolname=current_user").fetch_one(tx.conn()).await?;
    assert_eq!(role, ("aifina_runtime".into(), true, false));
    let org = owner.org_id.as_str();
    for table in [
        "agt_session",
        "agt_run",
        "agt_events",
        "agt_confirmation_tokens",
    ] {
        let sql = AssertSqlSafe(format!("SELECT count(*) FROM {table} WHERE org_id=$1"));
        assert_eq!(
            sqlx::query_scalar::<_, i64>(sql)
                .bind(org)
                .fetch_one(tx.conn())
                .await?,
            0
        );
    }
    for sql in [
        "UPDATE agt_session SET is_tainted=true WHERE org_id=$1",
        "UPDATE agt_confirmation_tokens SET status='expired' WHERE org_id=$1",
        "UPDATE agt_run SET disclosed_tools_count=1 WHERE org_id=$1",
    ] {
        assert_eq!(
            sqlx::query(sql)
                .bind(org)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            0
        );
    }
    let err = sqlx::query(SESSION)
        .bind(org)
        .bind(other.session_id.as_str())
        .bind(other.actor_id.as_str())
        .bind(17_i64)
        .execute(tx.conn())
        .await
        .err()
        .ok_or("foreign write")?;
    sqlstate(err, "42501");
    tx.rollback().await?;
    Ok(())
}

async fn guards(pool: &PgPool, admin: &PgPool, c: &TenantCtx, id: &str) -> Test {
    let org = c.org_id.as_str();
    let mark = "UPDATE agt_session SET is_tainted=is_tainted OR $2 WHERE org_id=$1 AND id=$3 RETURNING is_tainted";
    for commit in [false, true] {
        history(pool, c, id, false).await?;
        let mut tx = write(pool, c).await?;
        assert!(
            sqlx::query_scalar::<_, bool>(mark)
                .bind(org)
                .bind(true)
                .bind(c.session_id.as_str())
                .fetch_one(tx.conn())
                .await?
        );
        if commit {
            tx.commit().await?
        } else {
            tx.rollback().await?
        }
    }
    for (sql, state) in [
        (
            "UPDATE agt_session SET is_tainted=false WHERE org_id=$1",
            "55000",
        ),
        ("DELETE FROM agt_session WHERE org_id=$1", "filtered"),
        (
            "UPDATE agt_events SET metadata='{}' WHERE org_id=$1",
            "42501",
        ),
        ("DELETE FROM agt_events WHERE org_id=$1", "42501"),
    ] {
        let mut tx = write(pool, c).await?;
        let result = sqlx::query(sql).bind(org).execute(tx.conn()).await;
        if state == "filtered" {
            assert_eq!(result?.rows_affected(), 0, "{sql}");
        } else {
            sqlstate(result.err().ok_or(sql)?, state);
        }
        tx.rollback().await?;
        if state != "55000" {
            let mut tx = write(admin, c).await?;
            sqlstate(
                sqlx::query(sql)
                    .bind(org)
                    .execute(tx.conn())
                    .await
                    .err()
                    .ok_or("owner trigger")?,
                "55000",
            );
            tx.rollback().await?;
        }
    }
    Ok(())
}

async fn cross_run(pool: &PgPool, c: &TenantCtx, id: &str) -> Test {
    let mut tx = write(pool, c).await?;
    let sql="INSERT INTO agt_events(org_id,id,run_id,tool_name,confirmation_id,hitl_decision,created_at_ms,arguments,metadata)
        SELECT org_id,$2,$3,'journal',id,'approve',18,'{}','{}' FROM agt_confirmation_tokens WHERE org_id=$1 LIMIT 1";
    let err = sqlx::query(sql)
        .bind(c.org_id.as_str())
        .bind(PrefixedUlid::generate("evt")?.as_str())
        .bind(id)
        .execute(tx.conn())
        .await
        .err()
        .ok_or("token from another valid run")?;
    sqlstate(err, "23503");
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn approval_history_and_signed_posting() -> Test {
    if posting::spawn_signed_host()? {
        return Ok(());
    }
    let pg = SERVER
        .get_or_init(|| TestPg19::start("approval", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let owner = journal_host::ctx();
    let sibling = TenantCtx {
        tenant_id: owner.tenant_id.clone(),
        ..journal_host::ctx()
    };
    let foreign = journal_host::ctx();
    let contexts = [&owner, &sibling, &foreign];
    let admin = journal_host::initialize(pg, &contexts).await?;
    let fresh = catalog(&admin).await?;
    // Remove only the schema delta since the pre-confirmation journal.
    sqlx::raw_sql(
        "DROP TRIGGER agt_session_taint ON agt_session;
        DROP TRIGGER agt_session_delete ON agt_session;
        ALTER TABLE agt_session DROP COLUMN is_tainted;
        ALTER TABLE agt_run DROP COLUMN reserved_microcredits, DROP COLUMN captured_microcredits;
        ALTER TABLE agt_events DROP COLUMN confirmation_id, DROP COLUMN hitl_decision;
        DROP TABLE agt_confirmation_tokens;",
    )
    .execute(&admin)
    .await?;
    let mut rows = Vec::new();
    for c in contexts {
        let id = PrefixedUlid::generate("evt")?;
        seed(&admin, c, id.as_str()).await?;
        rows.push((c, id));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agt_events")
            .fetch_one(&admin)
            .await?,
        3
    );
    let (pool, bus, reads) = journal_host::open(pg, &contexts).await?;
    for _ in 0..2 {
        aifina_store_pg::apply_data_plane_p23_migrations(&admin).await?;
        assert_eq!(catalog(&admin).await?, fresh);
        for (c, id) in &rows {
            history(&pool, c, id.as_str(), false).await?;
        }
    }
    let id = rows[0].1.as_str();
    guards(&pool, &admin, &owner, id).await?;
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = journal_host::open(pg, &contexts).await?;
    let mut tx = write(&pool, &owner).await?;
    assert!(sqlx::query_scalar::<_,bool>("UPDATE agt_session SET is_tainted=is_tainted OR false WHERE org_id=$1 RETURNING is_tainted")
        .bind(owner.org_id.as_str()).fetch_one(tx.conn()).await?);
    tx.commit().await?;
    history(&pool, &owner, id, true).await?;
    assert_eq!(
        agent_events::project(&reads, &owner, id).await?.data["event"]["result"]["count"],
        3
    );
    for other in [&sibling, &foreign] {
        assert!(agent_events::project(&reads, other, id).await?.data["event"].is_null());
        isolation(&pool, &owner, other).await?;
    }
    let router = journal_host::placement(&pool, &contexts);
    let bus = actor_seats::ActorSeats(licensed_bus::licensed_bus(bus, router)?);
    for ctx in contexts {
        licensed_bus::activate_license(&bus.0, ctx, 1).await?;
    }
    conformance::exercise(&bus, &reads, &foreign, 201).await?;
    let mut tx = write(&pool, &foreign).await?;
    let totals: (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(DISTINCT e.metadata::jsonb->>'vector')
        FROM agt_events e JOIN cllm_metering_records m ON (m.org_id,m.run_id)=(e.org_id,e.run_id)
        JOIN cmd_receipt r ON r.org_id=e.org_id AND r.id=m.receipt_id
        WHERE e.org_id=$1 AND m.state='settled' AND r.status='COMPLETED'",
    )
    .bind(foreign.org_id.as_str())
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(totals, (213, 213));
    tx.commit().await?;
    for (c, delegated) in [(&owner, false), (&sibling, true)] {
        posting::exercise(&admin, &pool, &bus, c, delegated).await?;
    }
    cross_run(&pool, &owner, id).await?;
    for other in [&sibling, &foreign] {
        isolation(&pool, &owner, other).await?
    }
    drop((bus, reads));
    pool.close().await;
    let (pool, _bus, reads) = journal_host::open(pg, &contexts).await?;
    for c in [&owner, &sibling] {
        posting::effects(&pool, &reads, c).await?;
    }
    history(&pool, &owner, id, true).await?;
    pool.close().await;
    admin.close().await;
    Ok(())
}
