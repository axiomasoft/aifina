//! Saved instructions through authenticated Axum, fenced PG19 dispatch and statement settlement.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[expect(
    dead_code,
    reason = "Use the HTTP client with the authority-bound host"
)]
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[expect(dead_code, reason = "Reuse deployed bank index expectations")]
#[path = "support/bank_catalog.rs"]
mod bank_catalog;
#[expect(dead_code, reason = "Reuse the bank setup and saved payment inputs")]
#[path = "support/bank_day.rs"]
mod bank_day;
#[path = "support/payment_delivery.rs"]
mod delivery;
#[path = "payment_delivery_pg/http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/role_tx.rs"]
mod role_tx;
#[expect(dead_code, reason = "Only the deployed shape and parent are needed")]
#[path = "../../aifina-store-sqlite/tests/support/payment_shapes.rs"]
mod shapes;
use aifina_core::{TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgPool, PgStoreError, metadata_database as database, treasury::PgBankStore,
    with_pg_pre_commit_guard,
};
use aifina_store_sqlite::engines::bank::{
    payment_orders::VIEW, proxyma::deliver, statement::TRANSACTIONS,
};
use aifina_testkit::{TestPg19, document_scenario::Call};
use bank_day::{ACCOUNT, Check, ENP, INVALID, order};
use delivery::*;
use journal_host::*;
use licensed_bus::*;
use role_tx::role_tx;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Row};
use std::sync::{Arc, OnceLock, atomic::Ordering::SeqCst};

static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const CURRENCY:&str="INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING";
const DB: &str = "payments";
const ROLE: &str = "axioma_app";

fn sqlstate(e: sqlx::Error, state: &str) {
    assert_eq!(
        e.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(state),
        "{e}"
    );
}
async fn constraints(pool: &PgPool, c: &TenantCtx, checks: &[(&str, &str)]) -> Check {
    for &(sql, code) in checks {
        let mut tx = role_tx(pool, c, ROLE, true).await?;
        sqlstate(
            sqlx::query(AssertSqlSafe(sql))
                .execute(tx.conn())
                .await
                .err()
                .ok_or(sql.to_owned())?,
            code,
        );
        tx.rollback().await?;
    }
    Ok(())
}
async fn catalog(pool: &PgPool, c: &TenantCtx, peers: &[&TenantCtx]) -> Check {
    for (table, parent) in TABLES {
        let mut owner = role_tx(pool, c, ROLE, false).await?;
        let roles:Vec<String>=sqlx::query_scalar("SELECT polname||'/'||polcmd::text||'/'||polpermissive::text FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1) AND c.relrowsecurity AND c.relforcerowsecurity AND row_security_active(c.oid) AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY 1").bind(table).fetch_all(owner.conn()).await?;
        assert_eq!(
            roles,
            [
                "axg_scope_delete/d/true",
                "axg_scope_insert/a/true",
                "axg_scope_select/r/true",
                "axg_scope_update/w/true",
                "axg_tenant/*/false"
            ],
            "{table}"
        );
        let columns: Vec<String> = sqlx::query_scalar(
            "SELECT string_agg(a.attname,',' ORDER BY k.seq)
             FROM pg_index i CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(num,seq)
             JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=k.num
             WHERE i.indrelid=to_regclass($1) AND i.indisunique AND i.indisvalid
             GROUP BY i.indexrelid ORDER BY 1",
        )
        .bind(table)
        .fetch_all(owner.conn())
        .await?;
        assert_eq!(columns, unique_columns(table), "{table}");
        let mut keys:Vec<String>=sqlx::query_scalar("SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid=to_regclass($1) AND contype IN ('f','p') AND convalidated ORDER BY 1").bind(table).fetch_all(owner.conn()).await?;
        let column = if parent == "bnk_account" {
            "account_id"
        } else {
            "connection_id"
        };
        let mut expected = vec![
            "PRIMARY KEY (org_id, id)".to_owned(),
            "FOREIGN KEY (org_id) REFERENCES core_organization(id) ON DELETE RESTRICT".into(),
            format!(
                "FOREIGN KEY (org_id, {column}) REFERENCES {parent}(org_id, id) ON DELETE RESTRICT"
            ),
        ];
        if table == "bnk_statement_tx" {
            expected.extend(["FOREIGN KEY (org_id, account_id, import_id) REFERENCES bnk_statement_import(org_id, account_id, id) ON DELETE RESTRICT".into(),"FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry(org_id, id) ON DELETE RESTRICT".into()]);
        }
        expected.sort();
        keys.sort();
        assert_eq!(keys, expected);
        if peers.is_empty() {
            owner.commit().await?;
            continue;
        }
        let rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT to_jsonb(t)::text FROM {table} t"
        )))
        .fetch_all(owner.conn())
        .await?;
        assert_eq!(
            rows.len(),
            match table {
                "bnk_statement_tx" => 4,
                // 1 DRAFT + 2 STATEMENT polls + 3 statement lineage records (hold/unmatched/external-42).
                "bnk_sync_job" => 6,
                _ => 1,
            }
        );
        owner.commit().await?;
        for peer in peers {
            let mut tx = role_tx(pool, peer, ROLE, true).await?;
            assert_eq!(
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table}"
                )))
                .fetch_one(tx.conn())
                .await?,
                0
            );
            assert_eq!(
                sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET id=id")))
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                0
            );
            let insert = AssertSqlSafe(format!(
                "INSERT INTO {table} SELECT * FROM jsonb_populate_record(NULL::{table},$1::jsonb)"
            ));
            sqlstate(
                sqlx::query(insert)
                    .bind(&rows[0])
                    .execute(tx.conn())
                    .await
                    .err()
                    .ok_or("foreign insert")?,
                "42501",
            );
            tx.rollback().await?;
        }
    }
    Ok(())
}

async fn upgrade(pg: &TestPg19, admin: &PgPool) -> Check {
    use aifina_store_pg::{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL};
    let mut c = ctx();
    c.org_id = shapes::ORG.parse()?;
    c.tenant_id = shapes::TENANT.parse()?;
    for (name, old) in [("prior_payment", true), ("prior_parent", false)] {
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(admin)
            .await?;
        let db = PgPool::connect(&pg.dsn(name, "postgres", "metadata_admin")).await?;
        let (before, _) = PG19_SDK_BASELINE_TABLES_RLS_SQL
            .split_once("-- Table: public.bnk_payment_order_58n")
            .ok_or("baseline")?;
        for ddl in [
            include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
            PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
            &format!("{before}COMMIT;"),
        ] {
            sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&db).await?;
        }
        if old {
            let table = shapes::predecessor(include_bytes!(
                "../../aifina-store-pg/sql/finbridge/tests/installed_receipts.zip"
            ))?;
            sqlx::raw_sql(AssertSqlSafe(table)).execute(&db).await?;
        }
        sqlx::query(CURRENCY).execute(&db).await?;
        let mut tx = role_tx(&db, &c, "postgres", true).await?;
        sqlx::query("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES($1,$2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')").bind(shapes::ORG).bind(shapes::TENANT).execute(tx.conn()).await?;
        sqlx::raw_sql(AssertSqlSafe(bank_day::parents(shapes::ORG)))
            .execute(tx.conn())
            .await?;
        if old {
            sqlx::query(shapes::INSERT).execute(tx.conn()).await?;
        }
        tx.commit().await?;
        database::apply_dp_ddl(&db).await?;
        database::seed_pg_org_and_accounts(&db, shapes::TENANT, shapes::ORG, 1, "ACTIVE", false)
            .await?;
        for pass in 0..2 {
            aifina_store_pg::adapters::tax::migrate(&db).await?;
            let (pool, _, _) = open_in(pg, &[&c], name).await?;
            let mut tx = role_tx(&pool, &c, ROLE, true).await?;
            if !old && pass == 0 {
                sqlx::query(shapes::INSERT).execute(tx.conn()).await?;
            }
            assert_eq!(
                sqlx::query_scalar::<_, i64>(shapes::PRESERVED)
                    .fetch_one(tx.conn())
                    .await?,
                1
            );
            tx.commit().await?;
            catalog(&pool, &c, &[]).await?;
            constraints(&pool, &c, &CHECKS[..4]).await?;
            pool.close().await;
        }
        db.close().await;
    }
    Ok(())
}
async fn audit(
    pool: &PgPool,
    c: &TenantCtx,
    exported: bool,
    rows: i64,
    paid: Option<&str>,
) -> Check {
    let mut tx = role_tx(pool, c, ROLE, false).await?;
    let row = sqlx::query(AUDIT)
        .bind(c.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    check_audit(
        (0..14)
            .map(|i| {
                if (5..11).contains(&i) {
                    row.get::<i64, _>(i).to_string()
                } else {
                    row.get(i)
                }
            })
            .collect(),
        exported,
        rows,
        paid,
    )?;
    tx.commit().await?;
    Ok(())
}
async fn wait_for(pool: &PgPool, c: &TenantCtx, state: &str) -> Check {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let mut tx = role_tx(pool, c, ROLE, false).await?;
            let current: String =
                sqlx::query_scalar("SELECT state FROM bnk_sync_job WHERE job_kind='DRAFT'")
                    .fetch_one(tx.conn())
                    .await?;
            tx.commit().await?;
            if current == state {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    Ok(())
}
fn env(call: Call) -> CommandEnvelope {
    CommandEnvelope {
        command_key: call.key.into(),
        payload: call.body,
        idempotency_key: call.idempotency,
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_draft_recovery_and_settlement() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("payment-delivery", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = c.tenant_id.to_owned();
    let other = ctx();
    let contexts = [&c, &sibling, &other];
    let admin = initialize(pg, &contexts).await?;
    let budget_sql =
        aifina_schema_gen::budget_version_tables::upgrade_sql(true).map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(budget_sql))
        .execute(&admin)
        .await?;
    sqlx::query(CURRENCY).execute(&admin).await?;
    let (sql, install) = inputs(&c.org_id, true)?;
    let mut tx = role_tx(&admin, &c, "postgres", true).await?;
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
    sqlx::query(
        "INSERT INTO public.trs_budget_counter \
         (id, org_id, currency_code, schema_version, active_revision_id, active_revision_no, \
          request_reserved_minor, execution_reserved_minor, executed_minor, \
          legacy_unsplit_reserved_minor, split_status, updated_at_ms) \
         VALUES ('lim_01J00000000000000000000001', $1, 'RUB', 1, NULL, NULL, 1250050, 1250050, 0, NULL, 'VERIFIED', 1000) \
         ON CONFLICT DO NOTHING",
    )
    .bind(c.org_id.as_str())
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    let dir = tempfile::tempdir()?;
    let bank = Arc::new(Gateway::default());
    let vault = Arc::new(aifina_store_sqlite::os_secret_store::InMemoryOsSecretStore::new());
    let (pool, base, _) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
    let mut author = c.to_owned();
    author.active_role_id = "org_admin".into();
    activate_license(&bus, &author, 1).await?;
    command(&bus, &author, install).await?;
    let saved = bus.dispatch(&c, env(order(true))).await?;
    let (state, app) = http::host(&pool, &c, dir.path(), &bank, vault.clone()).await?;
    http::matrix(&state, &app, &c, dir.path()).await?;
    let body = http::proof(&c)?;
    let (status, _, p) = with_pg_pre_commit_guard(
        Arc::new(|| Box::pin(async { Err(PgStoreError::Backend("rollback delivery".into())) })),
        http::post(&app, "operator", KEY, &body),
    )
    .await?;
    assert_eq!(status, 503, "{p}");
    assert_eq!(p["code"], "axioma.infra.upstream_unavailable");
    assert_eq!(p["status"], 503);
    assert_eq!(p["type"], "urn:axioma:problem:infra:upstream-unavailable");
    assert_eq!(bank.uploads.load(SeqCst), 0);
    let mut tx = role_tx(&pool, &c, ROLE, false).await?;
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM bnk_payment_order_58n WHERE state='DRAFT' AND NOT EXISTS(SELECT 1 FROM bnk_sync_job)").fetch_one(tx.conn()).await?,1);
    tx.commit().await?;
    bank.lose_ack.store(true, SeqCst);
    bank.mismatch.store(true, SeqCst);
    let (key, receipt) = http::race(&app, &body).await?;
    wait_for(&pool, &c, "DISPATCHING").await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while bank.accepted.load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    audit(&pool, &c, false, 1, None).await?;
    drop((bus, state, app));
    pool.close().await;
    bank.mismatch.store(false, SeqCst);
    aifina_store_pg::adapters::tax::migrate(&admin).await?;
    let (pool, base, q) = open(pg, &contexts).await?;
    let router = placement(&pool, &contexts);
    let bus = pg_session::SessionBus::new(base, router.clone())?;
    let (state, app) = http::host(&pool, &c, dir.path(), &bank, vault).await?;
    // Verify PgBankStore persisted draft handoff state across PG host restart.
    let (get_status, get_body) = http::get_order(&app, "operator").await?;
    assert_eq!(get_status, 200, "{get_body}");
    assert_eq!(get_body["data"]["handoff"]["jobId"], ENP, "{get_body}");
    assert_eq!(
        get_body["data"]["handoff"]["payment"], "unconfirmed",
        "{get_body}"
    );
    let before = bank.lookups.load(SeqCst);
    bank.duplicate.get_or_init(|| tokio::sync::Barrier::new(2));
    let again = || http::post(&app, "operator", &key, &body);
    let ((status, replay, outcome), second) = tokio::try_join!(again(), again())?;
    assert_eq!((second.0, second.1), (202, true));
    assert_eq!(second.2, receipt);
    assert_eq!((status, replay), (202, true), "{outcome}");
    assert_eq!(outcome, receipt);
    wait_for(&pool, &c, "DONE").await?;
    audit(&pool, &c, true, 1, None).await?;
    let view = query(&q, &c, VIEW, json!({"orderId":ENP})).await?;
    assert_eq!(view["externalDraftId"], "external-42");
    let store = PgBankStore(router, Arc::new(PerOrgTokenBucket::new()));
    for tag in ["poll", "duplicate"] {
        let call = poll(tag);
        let key = call.idempotency.to_owned();
        command(&bus, &c, call).await?;
        deliver(&store, &bank.proxy(), &c, &key).await?;
    }
    let rows = query(&q, &c, TRANSACTIONS, json!({})).await?;
    for tag in ["hold", "unmatched"] {
        let err = bus
            .dispatch(&c, env(settle(tag, movement(&rows, tag)?)))
            .await
            .err()
            .ok_or("unexpected allocation")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.validation.invalid_payload"),
            "{err}"
        );
    }
    audit(&pool, &c, true, 4, None).await?;
    let paid = movement(&rows, "external-42")?;
    for tag in ["allocated", "repeated"] {
        command(&bus, &c, settle(tag, paid)).await?;
    }
    drop((bus, q, app, state, store));
    pool.close().await;
    aifina_store_pg::adapters::tax::migrate(&admin).await?;
    let (pool, base, q) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(base, placement(&pool, &contexts))?;
    let replay = bus.dispatch(&c, env(order(true))).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, saved.cmd_receipt_id);
    let mut wrong = c.to_owned();
    wrong.tenant_id = other.tenant_id.to_owned();
    let err = bus
        .dispatch(&wrong, env(order(true)))
        .await
        .err()
        .ok_or("tenant write")?;
    assert_eq!((err.status, err.code.as_str()), (403, "SEAT_LEASE_INVALID"));
    let err = q
        .execute(
            &wrong,
            QueryRequest {
                view_key: VIEW.into(),
                filters: json!({"orderId":ENP}),
                cursor: None,
                limit: 1,
            },
        )
        .await
        .err()
        .ok_or("tenant read")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "axioma.authz.access_denied")
    );
    audit(&pool, &c, true, 4, Some(paid)).await?;
    constraints(&pool, &c, &CHECKS).await?;
    catalog(&pool, &c, &[&sibling, &other]).await?;
    assert_eq!(bank.uploads.load(SeqCst), 1);
    assert_eq!(bank.lookups.load(SeqCst), before + 2);
    pool.close().await;
    upgrade(pg, &admin).await?;
    admin.close().await;
    Ok(())
}
