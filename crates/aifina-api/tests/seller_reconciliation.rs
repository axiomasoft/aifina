//! Runtime seller settlement after populated upgrades.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[expect(dead_code, reason = "Shared seller entitlement only")]
#[path = "export_compliance_restart/cases.rs"]
mod cases;
#[path = "../../aifina-testkit/src/seller_scenario/controls.rs"]
mod controls;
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
#[path = "support/role_tx.rs"]
mod scoped;
#[expect(dead_code, reason = "Types referenced by the shared license module")]
#[path = "export_compliance_restart/signed.rs"]
mod signed;
use aifina_core::{TenantCtx, jcs_sha256_hex};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::metadata_database::seed_pg_org_and_accounts as seed_org;
use aifina_store_pg::{self as pg, PgPool, metadata_database as database};
use aifina_testkit::seller_scenario::*;
use aifina_testkit::{TestPg19, document_scenario::Call};
use controls::*;
use journal_host::*;
use scoped::role_tx;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;

const DB: &str = "seller_fresh";
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn schema(pool: &PgPool) -> Test<Vec<String>> {
    for spec in aifina_schema_gen::seller_report_tables::tables()
        .into_iter()
        .take(5)
    {
        let table = spec.name;
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&spec)?;
        assert!(ddl.contains("install_paired_force_rls"));
        let policies: Vec<String> = sqlx::query_scalar("SELECT policyname::text FROM pg_policies JOIN pg_class ON oid=to_regclass(tablename::text) WHERE relrowsecurity AND relforcerowsecurity AND schemaname='public' AND tablename=$1 AND roles=ARRAY['axioma_app']::name[]
          AND ((permissive='RESTRICTIVE' AND cmd='ALL' AND qual=with_check AND qual LIKE '%org_id = %axioma.current_org_id()%')
          OR (permissive='PERMISSIVE' AND cmd IN ('SELECT','INSERT','UPDATE') AND coalesce(qual,with_check) LIKE '%axioma.current_actor_id()%IS NOT NULL%')) ORDER BY 1")
            .bind(table).fetch_all(pool).await?;

        let mut names = vec!["axg_scope_insert", "axg_scope_select", "axg_tenant"];
        if table != "mkt_payout_reconciliation" {
            names.insert(2, "axg_scope_update");
        }
        assert_eq!(policies, names, "{table}");
    }
    let rows: Vec<String> = sqlx::query_scalar("WITH t AS (SELECT oid,relname FROM pg_class WHERE relkind='r' AND relname LIKE 'mkt_%' AND relname NOT LIKE 'mkt_eaeu_%')
       SELECT relname||':'||pg_get_constraintdef(c.oid) FROM t JOIN pg_constraint c ON c.conrelid=t.oid WHERE c.convalidated AND c.contype='f'
       UNION ALL SELECT regexp_replace(pg_get_indexdef(i.indexrelid),'INDEX [^ ]+ ON','INDEX ON') FROM t JOIN pg_index i ON i.indrelid=t.oid WHERE i.indisvalid
       UNION ALL SELECT pg_get_triggerdef(g.oid) FROM t JOIN pg_trigger g ON g.tgrelid=t.oid WHERE NOT g.tgisinternal AND g.tgenabled='O'
       ORDER BY 1").fetch_all(pool).await?;
    assert!(rows.iter().any(|d| d.contains("UNIQUE")
        && d.contains("mkt_seller_report_line")
        && d.contains("(org_id, seller_cabinet_id, id)")));
    for (child, cols, parent, keys) in edges() {
        let expected =
            format!("{child}:FOREIGN KEY ({cols}) REFERENCES {parent}({keys})").replace(',', ", ");
        assert!(rows.contains(&expected), "{expected}");
    }
    assert!(rows.iter().any(|d| d.contains("UNIQUE")
        && d.contains("mkt_reward_netting_period")
        && d.contains(UNIQUE)));
    Ok(rows)
}
async fn rows(pool: &PgPool, c: &TenantCtx, sql: String) -> Test<Vec<String>> {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let result = sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_all(tx.conn())
        .await?;
    tx.rollback().await?;
    Ok(result)
}
async fn seed(pool: &PgPool, c: &TenantCtx, sql: String) -> Test {
    let mut tx = role_tx(pool, c, "axioma_app", true).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}
async fn upgrade(
    pg: &TestPg19,
    name: &str,
    contexts: &[&TenantCtx],
    usn: bool,
    catalog: &str,
    fresh: &[String],
) -> Test<(PgPool, String)> {
    let db = PgPool::connect(&pg.dsn(name, "postgres", "metadata_admin")).await?;
    let dir = tempfile::tempdir()?;
    let old = baseline(dir.path(), true, usn)?;
    // The frozen script references its own cabinet key before creating that
    // unique index (42830). Install the exact same FK after the index.

    let fk = "FOREIGN KEY (org_id, seller_cabinet_id, origin_line_id) REFERENCES mkt_seller_report_line (org_id, seller_cabinet_id, id)";
    assert_eq!(old.matches(fk).count(), usize::from(usn));
    let ddl = if usn {
        old.replace(&format!("{fk},"), "")
            + &format!("\nALTER TABLE mkt_seller_report_line ADD {fk};")
    } else {
        old
    };
    for sql in [
        include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        &ddl,
        pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        include_str!("seller_migrator.sql"),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&db).await?;
    }
    for c in contexts {
        seed_org(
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
    let org = &owner.org_id;

    sqlx::raw_sql(AssertSqlSafe(catalog)).execute(&db).await?;

    seed(&db, owner, predecessor(org, usn)?).await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('mkt_reward_netting_period') IS NULL")
            .fetch_one(&db)
            .await?
    );
    let old = rows(&db, owner, history(org, usn)).await?;
    assert_eq!(old.len(), if usn { 4 } else { 2 });
    let digest = jcs_sha256_hex(&old)?;
    let migration = PgPool::connect(&pg.dsn(name, "aifina_migrator", "seller_migrate")).await?;
    for _ in 0..2 {
        // journal::tax_history reads the empty evidence sources with row_security=off.
        // Match its owner-only migration window without granting BYPASSRLS.
        sqlx::raw_sql("ALTER TABLE tax_period_lock NO FORCE ROW LEVEL SECURITY;
            ALTER TABLE tax_regime NO FORCE ROW LEVEL SECURITY; ALTER TABLE tax_filing_unit NO FORCE ROW LEVEL SECURITY;").execute(&migration).await?;
        pg::apply_data_plane_p23_migrations(&migration).await?;
        sqlx::raw_sql("ALTER TABLE tax_period_lock FORCE ROW LEVEL SECURITY;
            ALTER TABLE tax_regime FORCE ROW LEVEL SECURITY; ALTER TABLE tax_filing_unit FORCE ROW LEVEL SECURITY;").execute(&migration).await?;

        assert_eq!(
            jcs_sha256_hex(&rows(&db, owner, history(org, usn)).await?)?,
            digest
        );
    }
    migration.close().await;
    assert_eq!(schema(&db).await?, fresh);
    seed(&db, owner, sources(org, usn)?).await?;
    Ok((db, digest))
}
async fn isolation(pool: &PgPool, owner: &TenantCtx, other: &TenantCtx) -> Test {
    for spec in aifina_schema_gen::seller_report_tables::tables()
        .iter()
        .take(5)
    {
        let (table, org) = (spec.name, &owner.org_id);
        let sql = format!("SELECT CAST(count(*) AS TEXT) FROM {table} WHERE org_id='{org}'");
        assert_eq!(rows(pool, other, sql).await?, ["0"]);
        let mut tx = role_tx(pool, other, "axioma_app", true).await?;
        let err = sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO {table}(org_id,id) VALUES($1,$2)"
        )))
        .bind(owner.org_id.as_str())
        .bind(id("tst", 55))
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
async fn send(bus: &crate::pg_session::SessionBus, c: &TenantCtx, call: Call) -> Response {
    let mut user = c.clone();
    user.correlation_id = aifina_core::CommandReceiptId::generate();
    if call.key == "tax.install_pack" {
        user.active_role_id = "org_admin".into();
    }
    let cmd = CommandEnvelope {
        command_key: call.key.into(),
        idempotency_key: call.idempotency,
        payload: call.body,
    };
    bus.dispatch(&user, cmd)
        .await
        .map(|r| {
            let id = r.data["entryId"]
                .as_str()
                .or(r.data["aggregateId"].as_str())
                .unwrap_or_default();
            (
                id.into(),
                r.cmd_receipt_id.to_string(),
                r.idempotency_replayed,
            )
        })
        .map_err(|e| {
            eprintln!("{e:?}");
            (e.status, e.code)
        })
}
async fn exercise(
    pg: &TestPg19,
    name: &str,
    contexts: &[&TenantCtx],
    fresh: &[String],
    usn: bool,
    fail: bool,
) -> Test<Vec<String>> {
    let c = contexts[0];
    let org = &c.org_id;
    let rel = release(jiff::Timestamp::now().as_second())?;
    let (admin, digest) =
        upgrade(pg, name, contexts, usn, &catalog(org, &rel, true)?, fresh).await?;
    let connect = async || -> Test<_> {
        let (pool, bus, reads) = open_in(pg, contexts, name).await?;
        let bus = pg_session::SessionBus::new(bus, placement_in(&pool, contexts, name))?;
        Ok((pool, bus, reads))
    };
    let (pool, bus, reads) = connect().await?;
    assert!(sqlx::query_scalar::<_,bool>("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')").fetch_one(&pool).await?);
    for user in contexts {
        let payload = cases::seller_license(user.tenant_id.as_str())?;
        command(
            &bus,
            user,
            Call::new("lic.envelope.override", "activate", payload),
        )
        .await?;
    }
    let mut limited = c.clone();
    limited.active_role_id = "primary_accountant".into();
    denied(
        send(&bus, &limited, Call::new(POST, "limited-role", json!({}))).await,
        403,
        "aifina.authz.access_denied",
    )?;
    let unit = install(async |cmd| send(&bus, c, cmd).await, rel.request, usn).await?;
    if usn {
        seed(&pool, c, paid_lots(org, &unit)?).await?;
    }
    if fail {
        sqlx::raw_sql("CREATE FUNCTION reject_register() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'book unavailable'; END $$;
        CREATE TRIGGER reject_register BEFORE INSERT ON ru_vat_sales_book FOR EACH ROW EXECUTE FUNCTION reject_register()").execute(&admin).await?;
    }
    let vault = tempfile::tempdir()?;
    if fail && !usn {
        replay(async |i, next| {
            let (pool, bus, reads) = connect().await?;
            resume(&bus, c, vault.path(), &test_signing_key(), i, next).await?;
            let view = if i == 0 {
                Value::Null
            } else {
                query(&reads, c, GET, connector_filter()).await?
            };
            pool.close().await;
            Ok(view)
        })
        .await?;
    }
    let scenario = before(vault.path(), fail, org, &unit, usn, async |cmd| {
        send(&bus, c, cmd).await
    })
    .await?;
    for (user, cab) in [(contexts[1], CAB), (contexts[2], CAB), (c, OTHER)] {
        let filters = json!({"cabinetId":cab,"externalReportId":"retail"});
        let req = QueryRequest {
            view_key: GET.into(),
            filters,
            cursor: None,
            limit: 1,
        };
        let e = reads
            .execute(user, req)
            .await
            .err()
            .ok_or("foreign report")?;
        assert_eq!((e.status, e.code.as_str()), (422, INVALID));
    }
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = connect().await?;
    assert_eq!(rows(&pool, c, rollback(org, true)).await?, ["0"]);
    if fail {
        sqlx::query("DROP TRIGGER reject_register ON ru_vat_sales_book")
            .execute(&admin)
            .await?;
    }
    let dispatch = async |cmd| send(&bus, c, cmd).await;
    let read = async |v| -> Test<Value> { Ok(query(&reads, c, GET, v).await?) };
    let bank = scenario.retry(org, dispatch, read).await?;
    let snapshot = rows(&pool, c, snapshot_sql(org, true)).await?;
    verify(&rows(&pool, c, evidence(org)).await?, usn, false)?;
    if !fail {
        pool.close().await;
        admin.close().await;
        return Ok(snapshot);
    }
    seed(&pool, c, statement(org, &bank)).await?;
    let (close, receipt) = scenario.settle(dispatch, read).await?;
    for other in &contexts[1..] {
        isolation(&pool, c, other).await?;
    }
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = connect().await?;
    let view = query(&reads, c, GET, select(0)).await?;
    after(
        async |cmd| send(&bus, c, cmd).await,
        close,
        &receipt,
        view,
        usn,
        "axioma.idempotency.fingerprint_mismatch",
    )
    .await?;
    verify(&rows(&pool, c, evidence(org)).await?, usn, true)?;
    assert_eq!(
        jcs_sha256_hex(&rows(&pool, c, history(org, usn)).await?)?,
        digest
    );
    let roles = [("writer", "chief_accountant")];
    let license = licensed_bus::licensed_bus;
    let (hp, app) = http::open_http_host(
        pg,
        name,
        c,
        |p, cs| placement_in(p, cs, name),
        license,
        &roles,
        |_| {},
    )
    .await?;
    let path = "/api/v1/metadata/commands/sellers.report.post";
    let wrong = json!({"cabinetId":OTHER,"externalReportId":"retail"});
    let (status, _, bytes) =
        http::http_post_as(&app, "writer", path, "seller-foreign-cabinet", &wrong).await?;
    let problem: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status.as_u16(), 422, "{problem}");
    assert_eq!(
        problem["type"],
        "urn:axioma:problem:validation:invalid-payload"
    );
    assert_eq!(problem["code"], INVALID);
    assert_eq!(problem["status"], 422);
    drop((app, bus, reads));
    hp.close().await;
    pool.close().await;
    admin.close().await;
    Ok(snapshot)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settlement_across_postgres_upgrades() -> Test {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = SERVER
        .get_or_init(|| TestPg19::start("seller", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let owner = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = owner.tenant_id.clone();
    let foreign = ctx();
    let contexts = [&owner, &sibling, &foreign];
    let db = initialize(pg, &contexts).await?;
    let fresh = schema(&db).await?;
    for (name, usn) in [("seller_intake", false), ("seller_period", true)] {
        let run = async |fail| -> Test<Vec<String>> {
            let name = format!("{name}_{}", if fail { "retry" } else { "clean" });
            sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
                .execute(&db)
                .await?;
            Box::pin(exercise(pg, &name, &contexts, &fresh, usn, fail)).await
        };
        let retry = run(true).await?;
        assert_eq!(retry, run(false).await?);
        eprintln!("snapshot {usn} {}", jcs_sha256_hex(&retry)?);
    }
    db.close().await;
    Ok(())
}
