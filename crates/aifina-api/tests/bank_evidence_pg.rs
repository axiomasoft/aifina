//! Bank reconciliation, order rejection and forced tenant isolation on one PG19 server.
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "support/bank_catalog.rs"]
mod bank_catalog;
#[path = "support/bank_day.rs"]
mod bank_day;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/role_tx.rs"]
mod role_tx;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgStoreError, metadata_database as database,
    treasury::PgBankStore, with_pg_pre_commit_guard,
};
use aifina_store_sqlite::engines::bank::{
    payment_orders::VIEW, proxyma::deliver, statement::TRANSACTIONS,
};
use aifina_testkit::{TestPg19, document_scenario::Call};
use bank_catalog::*;
use bank_day::*;
use journal_host::*;
use licensed_bus::*;
use role_tx::role_tx;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const DB: &str = "bank_day";
const CURRENCY:&str="INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING";

async fn send(
    bus: &PgCommandBus,
    c: &TenantCtx,
    call: Call,
) -> Result<CommandReceipt, ProblemDetails> {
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
fn denied<T>(result: Result<T, ProblemDetails>, status: u16, code: &str) -> Check {
    let err = result.err().ok_or("unexpected acceptance")?;
    assert_eq!((err.status, err.code.as_str()), (status, code), "{err}");
    Ok(())
}
fn sqlstate(err: sqlx::Error, state: &str) {
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(state),
        "{err}"
    );
}

async fn catalog(db: &PgPool) -> Check {
    for (name, _) in TABLES {
        let roles:Vec<String>=sqlx::query_scalar("SELECT polname||'/'||polcmd::text||'/'||polpermissive::text
            FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.relname=$1 AND c.relnamespace='public'::regnamespace
            AND c.relrowsecurity AND c.relforcerowsecurity AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY 1")
            .bind(name).fetch_all(db).await?;
        assert_eq!(
            roles,
            [
                "axg_scope_delete/d/true",
                "axg_scope_insert/a/true",
                "axg_scope_select/r/true",
                "axg_scope_update/w/true",
                "axg_tenant/*/false"
            ],
            "{name}"
        );
        let columns: Vec<String> = sqlx::query_scalar(
            "SELECT string_agg(a.attname,',' ORDER BY k.seq)
             FROM pg_index i CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(num,seq)
             JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=k.num
             WHERE i.indrelid=to_regclass($1) AND i.indisunique AND i.indisvalid
             GROUP BY i.indexrelid ORDER BY 1",
        )
        .bind(name)
        .fetch_all(db)
        .await?;
        assert_eq!(columns, unique_columns(name), "{name}");
        let mut keys:Vec<String>=sqlx::query_scalar("SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid=to_regclass($1) AND contype IN ('p','f')").bind(name).fetch_all(db).await?;
        let mut expected = vec![
            "PRIMARY KEY (org_id, id)",
            "FOREIGN KEY (org_id) REFERENCES core_organization(id) ON DELETE RESTRICT",
        ];
        if name != "bnk_cat_rule" {
            expected.push("FOREIGN KEY (org_id, account_id) REFERENCES bnk_account(org_id, id) ON DELETE RESTRICT");
        }
        if name == "bnk_statement_tx" {
            expected.extend(["FOREIGN KEY (org_id, account_id, import_id) REFERENCES bnk_statement_import(org_id, account_id, id) ON DELETE RESTRICT","FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry(org_id, id) ON DELETE RESTRICT"]);
        }
        keys.sort();
        expected.sort();
        assert_eq!(keys, expected, "{name}");
    }
    Ok(())
}

async fn predecessor(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Check {
    use aifina_store_pg::{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL};
    sqlx::query("CREATE DATABASE bank_history")
        .execute(admin)
        .await?;
    let dsn = pg.dsn("bank_history", "postgres", "metadata_admin");
    let db = PgPool::connect(&dsn).await?;
    let (parent, _) = PG19_SDK_BASELINE_TABLES_RLS_SQL
        .split_once("-- Table: public.bnk_statement_import")
        .ok_or("baseline")?;
    for ddl in [
        include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    ] {
        sqlx::raw_sql(ddl).execute(&db).await?;
    }
    sqlx::raw_sql(AssertSqlSafe(format!("{parent}COMMIT;")))
        .execute(&db)
        .await?;
    let mut tx = role_tx(&db, c, "postgres", true).await?;
    sqlx::raw_sql(AssertSqlSafe(history(
        c.org_id.as_str(),
        c.tenant_id.as_str(),
    )))
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    for (name, _) in TABLES {
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NULL")
                .bind(name)
                .fetch_one(&db)
                .await?
        );
    }
    database::apply_dp_ddl(&db).await?;
    database::seed_pg_org_and_accounts(
        &db,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    db.close().await;
    let db = PgPool::connect(&dsn).await?;
    aifina_store_pg::adapters::tax::migrate(&db).await?;
    catalog(&db).await?;
    db.close().await;
    let (pool, _, _) = open_in(pg, &[c], "bank_history").await?;
    let mut tx = role_tx(&pool, c, "axioma_app", false).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT account_20 FROM bnk_account WHERE id=$1")
            .bind(BANK)
            .fetch_one(tx.conn())
            .await?,
        ACCOUNT
    );
    tx.commit().await?;
    reject_imports(&pool, c).await?;
    pool.close().await;
    Ok(())
}

async fn reject_imports(pool: &PgPool, c: &TenantCtx) -> Check {
    for (account, end, state) in BAD_IMPORTS {
        let mut tx = role_tx(pool, c, "axioma_app", true).await?;
        let err = sqlx::query(IMPORT_PROBE)
            .bind(c.org_id.as_str())
            .bind(account)
            .bind(end)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("accepted invalid import")?;
        sqlstate(err, state);
        tx.rollback().await?;
    }
    Ok(())
}

async fn check_rows(pool: &PgPool, c: &TenantCtx, peers: &[&TenantCtx]) -> Check {
    let mut tx = role_tx(pool, c, "axioma_app", false).await?;
    let audit: (i64, i64, i64, i64) = sqlx::query_as(AUDIT)
        .bind(c.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(audit, (4, 1, 10, 8));
    let legs: Vec<String> = sqlx::query_scalar(POSTED)
        .bind(c.org_id.as_str())
        .fetch_all(tx.conn())
        .await?;
    assert_eq!(legs, EXPECT);
    tx.commit().await?;
    reject_imports(pool, c).await?;
    for (sql, code) in CHECKS {
        let mut tx = role_tx(pool, c, "axioma_app", true).await?;
        sqlstate(
            sqlx::query(sql).execute(tx.conn()).await.err().ok_or(sql)?,
            code,
        );
        tx.rollback().await?;
    }
    for (table, n) in TABLES {
        let mut owned = role_tx(pool, c, "axioma_app", false).await?;
        let sql = AssertSqlSafe(format!("SELECT to_jsonb(t)::text FROM {table} t"));
        let rows: Vec<String> = sqlx::query_scalar(sql).fetch_all(owned.conn()).await?;
        assert_eq!(i64::try_from(rows.len())?, n, "{table}");
        owned.commit().await?;
        for peer in peers {
            let mut other = role_tx(pool, peer, "axioma_app", true).await?;
            let visible: i64 =
                sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                    .fetch_one(other.conn())
                    .await?;
            assert_eq!(visible, 0);
            let updated = sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET id=id")))
                .execute(other.conn())
                .await;
            if table == "bnk_statement_import" {
                sqlstate(updated.err().ok_or("WORM update")?, "42501");
                other.rollback().await?;
                other = role_tx(pool, peer, "axioma_app", true).await?;
            } else {
                assert_eq!(updated?.rows_affected(), 0);
            }
            let insert = AssertSqlSafe(format!(
                "INSERT INTO {table} SELECT * FROM jsonb_populate_record(NULL::{table},$1::jsonb)"
            ));
            sqlstate(
                sqlx::query(insert)
                    .bind(&rows[0])
                    .execute(other.conn())
                    .await
                    .err()
                    .ok_or("foreign insert")?,
                "42501",
            );
            other.rollback().await?;
        }
    }
    Ok(())
}

async fn http(pg: &TestPg19, c: &TenantCtx) -> Check {
    use authenticated_http::*;
    let (pool, app) = open_http_host(
        pg,
        DB,
        c,
        placement,
        licensed_bus,
        &[("writer", "chief_accountant")],
        |_| {},
    )
    .await?;
    for call in edits() {
        let (status, replay, raw) = http_post_as(
            &app,
            "writer",
            "/api/v1/bank/payment-orders",
            &call.idempotency,
            &call.body,
        )
        .await?;
        let problem: Value = serde_json::from_slice(&raw)?;
        assert_eq!(status.as_u16(), 422, "{} {problem}", call.idempotency);
        assert!(!replay);
        assert_eq!(problem["code"], INVALID, "{problem}");
        assert_eq!(problem["status"], 422);
        assert_eq!(
            problem["type"],
            "urn:aifina:problem:bank:payment-58n-invalid"
        );
        assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&problem)?);
    }
    let mut reader = role_tx(&pool, c, "axioma_app", false).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM bnk_payment_order_58n")
            .fetch_one(reader.conn())
            .await?,
        0
    );
    reader.commit().await?;
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_bank_day() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("bank-evidence", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = ctx();
    let mut sibling = ctx();
    sibling.tenant_id = c.tenant_id.clone();
    let other = ctx();
    let contexts = [&c, &sibling, &other];
    let mut wrong = c.clone();
    wrong.tenant_id = other.tenant_id.clone();
    let first = initialize(pg, &contexts).await?;
    predecessor(pg, &first, &c).await?;
    for (mode, db) in [(0, DB), (1, "poll_first"), (2, "simultaneous")] {
        let admin = if db == DB {
            first.clone()
        } else {
            sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {db}")))
                .execute(&first)
                .await?;
            initialize_in(pg, &contexts, db).await?
        };
        catalog(&admin).await?;
        sqlx::query(CURRENCY).execute(&admin).await?;
        let (sql, install, opening) = seed(&c.org_id, true)?;
        let mut tx = role_tx(&admin, &c, "postgres", true).await?;
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
        tx.commit().await?;
        let mut evidence = None;
        let mut ids = None;
        for pass in 0..3 {
            if pass != 0 {
                aifina_store_pg::adapters::tax::migrate(&admin).await?;
                catalog(&admin).await?;
            }
            let (pool, base, q) = if mode == 0 {
                open(pg, &contexts).await?
            } else {
                open_in(pg, &contexts, db).await?
            };
            let router = placement_in(&pool, &contexts, db);
            let bus = licensed_bus(base, router.clone())?;
            let store = PgBankStore(router, Arc::new(PerOrgTokenBucket::new()));
            let write = async |call: Call| -> Check<Receipt> {
                let r = send(&bus, &c, call).await?;
                Ok((r.cmd_receipt_id.to_string(), r.idempotency_replayed))
            };
            let read =
                async |key: &str, v: Value| -> Check<Value> { Ok(query(&q, &c, key, v).await?) };
            if pass == 0 {
                let mut author = c.clone();
                author.active_role_id = "org_admin".into();
                activate_license(&bus, &author, 1).await?;
                command(&bus, &author, install.to_owned()).await?;
                if mode == 0 {
                    http(pg, &c).await?;
                }
                let failed = with_pg_pre_commit_guard(
                    Arc::new(|| {
                        Box::pin(async { Err(PgStoreError::Backend("bank precommit".into())) })
                    }),
                    send(&bus, &c, file("morning")),
                )
                .await;
                denied(failed, 503, "axioma.infra.upstream_unavailable")?;
                let mut tx = role_tx(&pool, &c, "axioma_app", false).await?;
                let effects:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM bnk_statement_import)+(SELECT count(*) FROM bnk_statement_tx)+(SELECT count(*) FROM bnk_daily_balance)+(SELECT count(*) FROM cmd_receipt WHERE command_type='bank.statements.import_file' AND status='COMPLETED')").fetch_one(tx.conn()).await?;
                assert_eq!(effects, 2);
                tx.commit().await?;
                let fetch = async |(call, proxy): Poll| -> Check {
                    let key = call.idempotency.to_owned();
                    write(call).await?;
                    deliver(&store, proxy.as_ref(), &c, &key).await?;
                    Ok(())
                };
                let gap = async |call| {
                    denied(
                        send(&bus, &c, call).await,
                        409,
                        "aifina.ledger.period_close_blocked_by_bank_gap",
                    )
                };
                evidence =
                    Some(exercise(&c.org_id, &opening, mode, write, fetch, gap, read).await?);
            } else if let Some(saved) = &evidence {
                saved.verify(write, read).await?;
                for call in [order(true), file("morning")] {
                    denied(
                        send(&bus, &wrong, call).await,
                        403,
                        "axioma.authz.access_denied",
                    )?;
                }
                for (key, filters) in [(VIEW, json!({"orderId":ENP})), (TRANSACTIONS, json!({}))] {
                    denied(
                        q.execute(
                            &wrong,
                            QueryRequest {
                                view_key: key.into(),
                                filters,
                                cursor: None,
                                limit: 1,
                            },
                        )
                        .await,
                        403,
                        "axioma.authz.access_denied",
                    )?;
                }
            }
            check_rows(&pool, &c, &[&sibling, &other]).await?;
            let mut reader = role_tx(&pool, &c, "axioma_app", false).await?;
            check_ids(
                &mut ids,
                sqlx::query_scalar(IDENTITIES)
                    .bind(c.org_id.as_str())
                    .fetch_all(reader.conn())
                    .await?,
            );
            reader.commit().await?;
            drop((bus, q, store));
            pool.close().await;
        }
        if db != DB {
            admin.close().await;
        }
    }
    first.close().await;
    Ok(())
}
