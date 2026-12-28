//! Runtime stock posting, paired isolation and recovery on historical PostgreSQL catalogs.
#![cfg(test)]
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::*;
use aifina_ports::{CommandBus, CommandEnvelope};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue, apply_data_plane_p23_migrations,
    metadata_database as database,
};
use aifina_testkit::{TestPg19, document_scenario::Call};
#[path = "inventory_reconciliation/cases.rs"]
mod cases;
#[path = "inventory_reconciliation/fixtures.rs"]
mod fixtures;
#[path = "support/journal_host.rs"]
#[expect(
    dead_code,
    reason = "use fallible dispatch and historical databases on the shared journal host"
)]
mod journal_host;
use cases::*;
use fixtures::*;
const DB: &str = "inventory_fresh";
async fn tenant<'a>(pool: &'a PgPool, c: &TenantCtx, write: bool) -> Check<TenantTx<'a>> {
    let context = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    Ok(TenantTx::begin(
        pool,
        if write {
            TenantTxPrologue::write(context)
        } else {
            TenantTxPrologue::read(context)
        },
    )
    .await?)
}
async fn catalog(db: &PgPool) -> Check<Vec<String>> {
    let mut result = Vec::new();
    for table in TABLES {
        let objects:Vec<String>=sqlx::query_scalar("SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid=to_regclass($1) AND convalidated
        UNION ALL SELECT indexdef FROM pg_indexes WHERE tablename=$1
        UNION ALL SELECT pg_get_triggerdef(oid) FROM pg_trigger WHERE tgrelid=to_regclass($1) AND NOT tgisinternal ORDER BY 1").bind(table).fetch_all(db).await?;
        assert!(
            objects.iter().any(|o| o.starts_with("FOREIGN KEY")),
            "{table}"
        );
        result.extend(objects);
    }
    Ok(result)
}
async fn history(db: &PgPool, c: &TenantCtx) -> Check<String> {
    let mut tx = tenant(db, c, false).await?;
    let rows: Vec<String> = sqlx::query_scalar(HISTORY).fetch_all(tx.conn()).await?;
    assert_eq!(rows.len(), 4);
    tx.commit().await?;
    Ok(jcs_sha256_hex(&rows)?)
}
async fn install(
    pg: &TestPg19,
    name: &str,
    sha: &str,
    c: &TenantCtx,
    peer: &TenantCtx,
    expected: &[String],
) -> Check<(PgPool, String)> {
    let db = PgPool::connect(&pg.dsn(name, "postgres", "metadata_admin")).await?;
    for ddl in [
        include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql").into(),
        aifina_store_pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.into(),
        baseline(sha, true)?,
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES ('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1)".into(),
        aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL.into(),
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL.into(),
        // Legacy views and trigger functions are owned by the initial installer.
        "GRANT SET ON PARAMETER session_replication_role TO aifina_migrator WITH GRANT OPTION;
        ALTER VIEW fin_posting_line OWNER TO aifina_owner;
        ALTER VIEW journal_schema_version OWNER TO aifina_owner;
        ALTER VIEW settlement_schema_version OWNER TO aifina_owner;
        ALTER VIEW fx_revaluation_schema_version OWNER TO aifina_owner;
        ALTER VIEW hr_staffing_over_capacity OWNER TO aifina_owner;
        ALTER FUNCTION axioma.tax_check_posting_period() OWNER TO aifina_owner;
        ALTER FUNCTION axioma.fn_ru_vat_advance_ledger_guard() OWNER TO aifina_owner;
        ALTER FUNCTION axioma.fn_ru_vat_book_period_lock_guard() OWNER TO aifina_owner;
        ALTER FUNCTION axioma.fn_ru_vat_deduction_cap_guard() OWNER TO aifina_owner;
        GRANT SELECT ON tax_period_lock TO aifina_migrator;".into(),
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&db).await?;
    }
    for (row, other) in [(c, false), (peer, true)] {
        let mut tx = tenant(&db, row, true).await?;
        sqlx::raw_sql(AssertSqlSafe(seed(row, other, sha)?))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    let digest = history(&db, c).await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('inv_marking_unit') IS NULL")
            .fetch_one(&db)
            .await?
    );
    let migrator = PgPool::connect(&pg.dsn(name, "aifina_migrator", "inventory_schema")).await?;
    for _ in 0..2 {
        apply_data_plane_p23_migrations(&migrator).await?;
        assert_eq!(digest, history(&db, c).await?);
    }
    // The global trigger pass runs before the register installer and sees new tables on pass two.
    let schema = catalog(&db).await?;
    assert_eq!(schema.len(), expected.len());
    for (x, y) in schema.iter().zip(expected) {
        assert_eq!(x, y);
    }
    migrator.close().await;
    for row in [c, peer] {
        database::seed_pg_org_and_accounts(
            &db,
            row.tenant_id.as_str(),
            row.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let mut tx = tenant(&db, c, true).await?;
    sqlx::raw_sql(AssertSqlSafe(valuation(c)?))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok((db, digest))
}
async fn verify(pool: &PgPool, c: &TenantCtx, peer: TenantCtx, sha: &str) -> Check {
    let mut tx = tenant(pool, c, false).await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT pg_has_role(current_user,'axioma_app','MEMBER')")
            .fetch_one(tx.conn())
            .await?
    );
    for table in TABLES {
        let rules:Vec<String>=sqlx::query_scalar("SELECT polname||'/'||polcmd::text||'/'||polpermissive::text FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
        AND c.relrowsecurity AND c.relforcerowsecurity AND row_security_active(c.oid)
        AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY 1").bind(table).fetch_all(tx.conn()).await?;
        assert_eq!(
            rules,
            [
                "axg_scope_delete/d/true",
                "axg_scope_insert/a/true",
                "axg_scope_select/r/true",
                "axg_scope_update/w/true",
                "axg_tenant/*/false"
            ],
            "{table}"
        );
    }
    for (sql, n) in checks(&c.org_id, sha, true) {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql.as_str()))
                .fetch_one(tx.conn())
                .await?,
            n,
            "{sql}"
        );
    }
    tx.commit().await?;
    for other in [journal_host::ctx(), peer] {
        let mut tx = tenant(pool, &other, false).await?;
        for table in TABLES {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table} WHERE org_id=$1"
                )))
                .bind(c.org_id.as_str())
                .fetch_one(tx.conn())
                .await?,
                0,
                "{table}"
            );
        }
        tx.commit().await?;
        for sql in [
            "INSERT INTO inv_movement_sequence(org_id,id,movement_id,seq) VALUES($1,$2,$3,50)",
            "INSERT INTO inv_sscc_container(org_id,id,sscc) VALUES($1,$2,$3)",
        ] {
            let mut tx = tenant(pool, &other, true).await?;
            let value = if sql.contains("inv_sscc") {
                "000000000000000031".to_string()
            } else {
                id("mov", 1)
            };
            let err = sqlx::query(sql)
                .bind(c.org_id.as_str())
                .bind(id("box", 88))
                .bind(value)
                .execute(tx.conn())
                .await
                .expect_err("foreign write");
            assert_eq!(
                err.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("42501"),
                "{err}"
            );
            tx.rollback().await?;
        }
    }
    Ok(())
}
async fn send_as(bus: &crate::pg_session::SessionBus, c: &TenantCtx, call: Call) -> Outcome {
    let mut user = c.clone();
    user.correlation_id = CommandReceiptId::generate();
    if matches!(call.key, RECORD | "inventory.stocktake.open") {
        user.active_role_id = "warehouse_marketplace".into();
    }
    bus.dispatch(
        &user,
        CommandEnvelope {
            command_key: call.key.into(),
            idempotency_key: call.idempotency,
            payload: call.body,
        },
    )
    .await
    .map(|r| {
        Receipt(
            r.cmd_receipt_id.to_string(),
            r.data["aggregateId"]
                .as_str()
                .expect("aggregate")
                .to_owned(),
            r.idempotency_replayed,
        )
    })
    .map_err(|e| {
        eprintln!("{}: {}", call.key, e.detail);
        (e.status, e.code)
    })
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_reconciliation() -> Check {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("inventory", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let fresh = journal_host::initialize(pg, &[]).await?;
    let expected = catalog(&fresh).await?;
    sqlx::query("ALTER ROLE aifina_migrator PASSWORD 'inventory_schema'")
        .execute(&fresh)
        .await?;
    for (sha, name) in BASES
        .into_iter()
        .zip(["inventory_fifo", "inventory_unbilled"])
    {
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&fresh)
            .await?;
        let c = journal_host::ctx();
        let mut peer = journal_host::ctx();
        peer.tenant_id = c.tenant_id.clone();
        let (db, digest) = install(pg, name, sha, &c, &peer, &expected).await?;
        let (pool, bus, reads) = journal_host::open_in(pg, &[&c, &peer], name).await?;
        let bus = pg_session::SessionBus::new(
            bus,
            journal_host::placement_in(&pool, &[&c, &peer], name),
        )?;
        let signed = aifina_testkit::license::signed_license_for_slots(
            &aifina_testkit::license::test_signing_key(),
            c.tenant_id.as_str(),
            1,
            "2029-12-31T23:59:59Z",
            &["app:accounting", "conf:trade_warehouse"],
            10,
        )?;
        let admin = TenantCtx {
            active_role_id: "org_admin".into(),
            ..c.clone()
        };
        journal_host::command(
            &bus,
            &admin,
            Call::new(
                "lic.envelope.override",
                "warehouse-license",
                serde_json::from_str(&signed)?,
            ),
        )
        .await?;
        sqlx::raw_sql("CREATE FUNCTION reject_atp() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'late stock failure'; END $$;
        CREATE TRIGGER reject_atp BEFORE INSERT ON sys_outbox FOR EACH ROW WHEN(NEW.topic='StockAtpChangedEvent') EXECUTE FUNCTION reject_atp();").execute(&db).await?;
        let send = async |call| send_as(&bus, &c, call).await;
        denied(send(movement(3)).await, 500, "aifina.tax.storage_error");
        let mut tx = tenant(&pool, &c, false).await?;
        for (table, n) in [
            ("fin_entry_seal", 2),
            ("inv_stock_movement", 2),
            ("inv_short_position", 0),
            ("sys_outbox", 0),
        ] {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table}"
                )))
                .fetch_one(tx.conn())
                .await?,
                n,
                "{table}"
            );
        }
        tx.commit().await?;
        sqlx::query("DROP TRIGGER reject_atp ON sys_outbox")
            .execute(&db)
            .await?;
        let reverse = sha == BASES[1];
        let saved = inventory(send, reverse).await;
        let mut recorder = c.clone();
        recorder.actor_id = ActorId::parse(&id("usr", 2))?;
        send_as(&bus, &recorder, record(&saved.sheet, "recorder"))
            .await
            .expect("first count");
        denied(
            send_as(&bus, &recorder, saved.approval()).await,
            403,
            "aifina.auth.sod_conflict",
        );
        let mut tx = tenant(&pool, &c, false).await?;
        let payload: String = sqlx::query_scalar(
            "SELECT payload_jcs FROM sys_outbox WHERE topic='SellerWithdrawalTask'",
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        let confirm = saved.confirmation(&c.org_id, &payload)?;
        let mut approver = c.clone();
        approver.actor_id = ActorId::parse(&id("usr", 3))?;
        let approve = async |call| send_as(&bus, &approver, call).await;
        sqlx::query("CREATE TRIGGER reject_writeoff BEFORE INSERT ON inv_stock_movement FOR EACH ROW WHEN(substr(NEW.basis_id,1,4)='stk_') EXECUTE FUNCTION reject_atp()").execute(&db).await?;
        saved.count(send, approve, reverse).await;
        let mut tx = tenant(&pool, &c, false).await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(OPEN_COUNT)
                .bind(c.org_id.as_str())
                .fetch_one(tx.conn())
                .await?,
            1
        );
        tx.commit().await?;
        sqlx::query("DROP TRIGGER reject_writeoff ON inv_stock_movement")
            .execute(&db)
            .await?;
        saved.finish(send, approve, reverse, confirm.clone()).await;
        drop((bus, reads));
        pool.close().await;
        let (pool, bus, reads) = journal_host::open_in(pg, &[&c, &peer], name).await?;
        let bus = pg_session::SessionBus::new(
            bus,
            journal_host::placement_in(&pool, &[&c, &peer], name),
        )?;
        saved
            .replay(
                async |call| send_as(&bus, &c, call).await,
                async |call| send_as(&bus, &approver, call).await,
                confirm,
                "axioma.idempotency.fingerprint_mismatch",
            )
            .await;
        projections(async |view: &str, filter| journal_host::query(&reads, &c, view, filter).await)
            .await?;
        verify(&pool, &c, peer, sha).await?;
        assert_eq!(digest, history(&db, &c).await?);
        pool.close().await;
        db.close().await;
    }
    fresh.close().await;
    Ok(())
}
