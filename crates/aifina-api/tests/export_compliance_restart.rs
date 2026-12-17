//! Runtime seller decisions across fresh and populated PostgreSQL installations.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "export_compliance_restart/cases.rs"]
mod cases;
#[path = "support/authenticated_http.rs"]
mod http;
#[expect(
    dead_code,
    reason = "The current-schema initializer runs only on the separate fresh database"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "export_compliance_restart/scenario.rs"]
mod scenario;
#[path = "support/role_tx.rs"]
mod scoped;
#[path = "export_compliance_restart/signed.rs"]
mod signed;
use aifina_core::{TenantCtx, jcs_sha256_hex};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use aifina_store_pg::{self as pg, PgPool, metadata_database as database};
use aifina_testkit::{TestPg19, document_scenario::Call};
use cases::*;
use journal_host::*;
use scenario::*;
use scoped::role_tx;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;

const DB: &str = "exports";
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn schema(pool: &PgPool) -> Test<Vec<String>> {
    for table in [Q, S] {
        let flags: (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity,relforcerowsecurity FROM pg_class WHERE oid=to_regclass($1)",
        )
        .bind(table)
        .fetch_one(pool)
        .await?;
        assert_eq!(flags, (true, true));
        let policies: Vec<String> = sqlx::query_scalar("SELECT policyname::text FROM pg_policies WHERE schemaname='public' AND tablename=$1 AND roles=ARRAY['axioma_app']::name[]
          AND ((permissive='RESTRICTIVE' AND cmd='ALL' AND qual=with_check AND qual LIKE '%org_id = %axioma.current_org_id()%')
          OR (permissive='PERMISSIVE' AND cmd IN ('SELECT','INSERT','UPDATE') AND coalesce(qual,with_check) LIKE '%axioma.current_actor_id()%IS NOT NULL%')) ORDER BY 1")
            .bind(table).fetch_all(pool).await?;
        assert_eq!(
            policies,
            [
                "axg_scope_insert",
                "axg_scope_select",
                "axg_scope_update",
                "axg_tenant"
            ]
        );
    }
    let rows: Vec<String> = sqlx::query_scalar("WITH t AS (SELECT oid,relname FROM pg_class WHERE relkind='r' AND relname LIKE 'mkt_eaeu_%')
       SELECT relname||':'||pg_get_constraintdef(c.oid) FROM t JOIN pg_constraint c ON c.conrelid=t.oid WHERE c.convalidated
       UNION ALL SELECT pg_get_indexdef(i.indexrelid) FROM t JOIN pg_index i ON i.indrelid=t.oid WHERE i.indisvalid
       UNION ALL SELECT pg_get_triggerdef(g.oid) FROM t JOIN pg_trigger g ON g.tgrelid=t.oid WHERE NOT g.tgisinternal AND g.tgenabled='O'
       ORDER BY 1").fetch_all(pool).await?;
    for (table, col, parent) in EDGES {
        let expected =
            format!("{table}:FOREIGN KEY (org_id, {col}) REFERENCES {parent}(org_id, id)");
        assert!(rows.contains(&expected), "{expected} {rows:?}");
    }
    check_unique_keys(&rows);
    Ok(rows)
}

async fn history_hash(pool: &PgPool, owner: &TenantCtx) -> Test<String> {
    let mut tx = role_tx(pool, owner, "axioma_app", false).await?;
    let rows: Vec<(String, String, String, String)> =
        sqlx::query_as(HISTORY).fetch_all(tx.conn()).await?;
    tx.rollback().await?;
    assert_eq!(rows.len(), 6);
    Ok(jcs_sha256_hex(&rows)?)
}
async fn install(pg: &TestPg19, contexts: &[&TenantCtx]) -> Test<(PgPool, String)> {
    let fresh = initialize_in(pg, contexts, "fresh_exports").await?;
    let expected = schema(&fresh).await?;
    fresh.close().await;
    let db = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    // The frozen script references its own cabinet key before creating that
    // unique index (42830). Install the exact same FK after the index.
    let old = baseline(true)?;
    let fk = "FOREIGN KEY (org_id, seller_cabinet_id, origin_line_id) REFERENCES mkt_seller_report_line (org_id, seller_cabinet_id, id)";
    assert_eq!(old.matches(fk).count(), 1);
    let ddl = old.replace(&format!("{fk},"), "")
        + &format!("\nALTER TABLE mkt_seller_report_line ADD {fk};");
    for sql in [
        include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        &ddl,
        pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        "ALTER ROLE aifina_migrator PASSWORD 'exports_migrate';
        GRANT SET ON PARAMETER session_replication_role TO aifina_migrator WITH GRANT OPTION;
        ALTER VIEW fin_posting_line OWNER TO aifina_owner;
        ALTER VIEW journal_schema_version OWNER TO aifina_owner;
        ALTER VIEW settlement_schema_version OWNER TO aifina_owner;
        ALTER VIEW fx_revaluation_schema_version OWNER TO aifina_owner;
        ALTER VIEW hr_staffing_over_capacity OWNER TO aifina_owner;
        ALTER FUNCTION axioma.tax_check_posting_period() OWNER TO aifina_owner;
        ALTER FUNCTION axioma.fn_ru_vat_advance_ledger_guard() OWNER TO aifina_owner;
        ALTER FUNCTION axioma.fn_ru_vat_book_period_lock_guard() OWNER TO aifina_owner;
        ALTER FUNCTION axioma.fn_ru_vat_deduction_cap_guard() OWNER TO aifina_owner;
        GRANT SELECT ON tax_period_lock TO aifina_migrator;",
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&db).await?;
    }
    for c in contexts {
        database::seed_pg_org_and_accounts(
            &db,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let owner = contexts[0];
    let pack = signed::release(Some(signed::schedule()))?;
    sqlx::raw_sql(AssertSqlSafe(catalog(&pack)?))
        .execute(&db)
        .await?;
    let mut seed = role_tx(&db, owner, "axioma_app", true).await?;
    sqlx::raw_sql(AssertSqlSafe(history(&owner.org_id)?))
        .execute(seed.conn())
        .await?;
    sqlx::query(INSTALL)
        .bind(owner.tenant_id.as_str())
        .bind(owner.org_id.as_str())
        .bind(&pack.digest)
        .bind(&pack.signature)
        .bind(&pack.manifest)
        .bind(&pack.data)
        .bind(&pack.bytes)
        .bind(&pack.module)
        .execute(seed.conn())
        .await?;
    seed.commit().await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NULL AND to_regclass($2) IS NULL")
            .bind(Q)
            .bind(S)
            .fetch_one(&db)
            .await?
    );
    let digest = history_hash(&db, owner).await?;
    let migration = PgPool::connect(&pg.dsn(DB, "aifina_migrator", "exports_migrate")).await?;
    for _ in 0..2 {
        // journal::tax_history reads the empty evidence sources with row_security=off.
        // Match its owner-only migration window without granting BYPASSRLS.
        sqlx::raw_sql("ALTER TABLE tax_period_lock NO FORCE ROW LEVEL SECURITY;
            ALTER TABLE tax_regime NO FORCE ROW LEVEL SECURITY; ALTER TABLE tax_filing_unit NO FORCE ROW LEVEL SECURITY;").execute(&migration).await?;
        pg::apply_data_plane_p23_migrations(&migration).await?;
        sqlx::raw_sql("ALTER TABLE tax_period_lock FORCE ROW LEVEL SECURITY;
            ALTER TABLE tax_regime FORCE ROW LEVEL SECURITY; ALTER TABLE tax_filing_unit FORCE ROW LEVEL SECURITY;").execute(&migration).await?;

        assert_eq!(history_hash(&db, owner).await?, digest);
    }
    // The global trigger pass runs before the incremental register installer.
    assert_eq!(schema(&db).await?, expected);
    migration.close().await;
    sqlx::raw_sql("CREATE FUNCTION reject_signal() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'radar unavailable'; END $$;
        CREATE TRIGGER reject_signal BEFORE INSERT ON sys_outbox FOR EACH ROW WHEN (NEW.topic='org.radar.signal.v1') EXECUTE FUNCTION reject_signal()").execute(&db).await?;
    Ok((db, digest))
}

async fn isolation(pool: &PgPool, owner: &TenantCtx, other: &TenantCtx, report: &Value) -> Test {
    for table in [Q, S] {
        let mut tx = role_tx(pool, other, "axioma_app", true).await?;
        let visible: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE org_id=$1"
        )))
        .bind(owner.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(visible, 0);
        let write = sqlx::query(AssertSqlSafe(format!(
            "UPDATE {table} SET status='INVALID' WHERE org_id=$1"
        )))
        .bind(owner.org_id.as_str())
        .execute(tx.conn())
        .await?;
        assert_eq!(write.rows_affected(), 0);
        let insert = if table == Q {
            "INSERT INTO mkt_eaeu_customs_stat_queue(org_id,id,report_line_id,eaeu_country_code,compliance_track,upd_7d_due_on,sla_due_on,status,created_at) VALUES($1,$2,$3,'BY','MP_BUYOUT_DOMESTIC_UPD','2026-04-30','2026-04-30','EXEMPT_FILED_BY_MP',1)"
        } else {
            "INSERT INTO mkt_eaeu_import_statement_165nk(org_id,id,report_line_id,queue_id,shipment_date,confirm_due_on,seller_tax_regime,fallback_vat_rate_code,export_base_minor,currency,status,created_at) VALUES($1,$2,$3,$4,'2026-05-15','2026-11-11','OSNO','OSNO_22',1,'RUB','PENDING_180D',1)"
        };
        let mut stmt = sqlx::query(insert)
            .bind(owner.org_id.as_str())
            .bind(id("tst", 20))
            .bind(id("lin", 0));
        if table == S {
            stmt = stmt.bind(tracker(report, 0)?["queueId"].as_str().ok_or("queue")?);
        }
        let err = stmt
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign insert")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{err}"
        );
        tx.rollback().await?;
    }
    Ok(())
}

async fn dispatch(
    bus: &crate::pg_session::SessionBus,
    c: &TenantCtx,
    call: Call,
) -> Result<CommandReceipt, aifina_core::ProblemDetails> {
    bus.dispatch(
        c,
        CommandEnvelope {
            command_key: call.key.into(),
            idempotency_key: call.idempotency,
            payload: call.body,
        },
    )
    .await
}
async fn audit(pool: &PgPool, c: &TenantCtx, report: &Value) -> Test {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let events =
        sqlx::query_as("SELECT event_id,payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic=$2")
            .bind(c.org_id.as_str())
            .bind(RADAR)
            .fetch_all(tx.conn())
            .await?;
    check_events(report, events, &c.org_id)?;
    tx.rollback().await?;
    for table in [Q, S] {
        let mut tx = role_tx(pool, c, "axioma_app", true).await?;
        let err = sqlx::query(AssertSqlSafe(format!(
            "UPDATE {table} SET status='INVALID' WHERE org_id=$1"
        )))
        .bind(c.org_id.as_str())
        .execute(tx.conn())
        .await
        .err()
        .ok_or("status")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("23514"),
            "{err}"
        );
        tx.rollback().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_export_decisions() -> Test {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = SERVER
        .get_or_init(|| TestPg19::start("export", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let bootstrap = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    sqlx::query("CREATE DATABASE fresh_exports")
        .execute(&bootstrap)
        .await?;
    bootstrap.close().await;
    let owner = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = owner.tenant_id.clone();
    let foreign = ctx();
    let contexts = [&owner, &sibling, &foreign];
    let (admin, digest) = install(pg, &contexts).await?;
    let connect = async || {
        let (pool, bus, reads) = open(pg, &contexts).await?;
        let bus = pg_session::SessionBus::new(bus, placement(&pool, &contexts))?;
        Ok::<_, String>((pool, bus, reads))
    };
    let (pool, bus, reads) = connect().await?;
    assert!(sqlx::query_scalar::<_,bool>("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')").fetch_one(&pool).await?);
    for c in contexts {
        command(
            &bus,
            c,
            Call::new(
                "lic.envelope.override",
                "activate",
                seller_license(c.tenant_id.as_str())?,
            ),
        )
        .await?;
    }
    for (c, cab) in [(&sibling, CAB), (&foreign, CAB), (&owner, OTHER)] {
        let sel = json!({"cabinetId":cab,"externalReportId":"sale"});
        let e = reads
            .execute(
                c,
                QueryRequest {
                    view_key: GET.into(),
                    filters: sel.clone(),
                    cursor: None,
                    limit: 1,
                },
            )
            .await
            .err()
            .ok_or("outside report")?;
        assert_eq!((e.status, e.code.as_str()), (422, INVALID), "{e:?}");
        let e = dispatch(&bus, c, Call::new(POST, "outside", sel))
            .await
            .err()
            .ok_or("outside post")?;
        assert_eq!((e.status, e.code.as_str()), (422, INVALID), "{e:?}");
    }
    let send = async |call| {
        dispatch(&bus, &owner, call)
            .await
            .map(|r| (r.cmd_receipt_id.to_string(), r.idempotency_replayed))
            .map_err(|e| {
                eprintln!("{e}");
                (e.status, e.code)
            })
    };
    let report = before(
        send,
        async |v| Ok(query(&reads, &owner, GET, v).await?),
        &foreign.org_id,
    )
    .await?;
    for c in [&sibling, &foreign] {
        isolation(&pool, &owner, c, &report).await?;
    }
    let mut tx = role_tx(&pool, &owner, "axioma_app", false).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic=$2"
        )
        .bind(owner.org_id.as_str())
        .bind(RADAR)
        .fetch_one(tx.conn())
        .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2"
        )
        .bind(owner.org_id.as_str())
        .bind(sweep("expiry", 12).idempotency)
        .fetch_one(tx.conn())
        .await?,
        0
    );
    tx.rollback().await?;
    sqlx::query("DROP TRIGGER reject_signal ON sys_outbox")
        .execute(&admin)
        .await?;
    let (http_pool, app) = http::open_http_host(
        pg,
        DB,
        &owner,
        placement,
        licensed_bus::licensed_bus,
        &[("writer", "chief_accountant")],
        |_| {},
    )
    .await?;
    let (status, _, bytes) = http::http_post_as(
        &app,
        "writer",
        "/api/v1/metadata/commands/sellers.report.post",
        "export-track-conflict",
        &incompatible(),
    )
    .await?;
    assert_eq!(status.as_u16(), 409, "{}", String::from_utf8_lossy(&bytes));
    let problem: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(problem["code"], INVALID);
    assert_eq!(problem["status"], 409);
    drop(app);
    http_pool.close().await;
    let (receipt, confirmed) = decide(send, &report).await?;
    let final_report = query(&reads, &owner, GET, selection()).await?;
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = connect().await?;
    let after = query(&reads, &owner, GET, selection()).await?;
    assert_eq!(after, final_report);
    let replay = dispatch(&bus, &owner, sweep("expiry", 12)).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id.as_str(), receipt);
    check_final(&after, &replay.data, confirmed)?;
    for (tag, day) in [("again", 12), ("inclusive", 11)] {
        let r = dispatch(&bus, &owner, sweep(tag, day)).await?;
        assert!(r.idempotency_replayed);
        assert_eq!(r.data["expiredCount"], 0);
    }
    let e = dispatch(&bus, &owner, sweep("expiry", 13))
        .await
        .err()
        .ok_or("conflict")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "axioma.idempotency.fingerprint_mismatch")
    );
    audit(&pool, &owner, &after).await?;
    assert_eq!(history_hash(&pool, &owner).await?, digest);
    pool.close().await;
    admin.close().await;
    Ok(())
}
