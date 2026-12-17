//! Production role, upgrade and catalog probes shared by both bank scenarios.
use super::*;
pub(super) const CURRENCY:&str="INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING";

pub(super) async fn send(
    bus: &impl aifina_ports::CommandBus,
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
pub(super) fn denied<T>(result: Result<T, ProblemDetails>, status: u16, code: &str) -> Check {
    let err = result.err().ok_or("unexpected acceptance")?;
    assert_eq!((err.status, err.code.as_str()), (status, code), "{err}");
    Ok(())
}
pub(super) fn sqlstate(err: sqlx::Error, state: &str) {
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(state),
        "{err}"
    );
}

pub(super) async fn catalog(db: &PgPool) -> Check {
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

pub(super) async fn predecessor(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Check {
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
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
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

pub(super) async fn reject_imports(pool: &PgPool, c: &TenantCtx) -> Check {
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

pub(super) async fn isolation(
    pool: &PgPool,
    c: &TenantCtx,
    peers: &[&TenantCtx],
    tables: &[(&str, i64)],
) -> Check {
    for &(table, n) in tables {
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
