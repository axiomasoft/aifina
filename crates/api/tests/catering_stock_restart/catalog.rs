use super::*;
use std::{fs, process::Command};

const TABLES: &str = "('resto_shift_report','resto_kitchen_consumption_doc','resto_catering_149_status','inv_short_position','inv_short_position_cover','inv_unbilled_receipt_link','inv_cost_adjustment_allocation','inv_movement_sequence')";
const HISTORY: &str = "SELECT count(*) FROM bnk_statement_tx b JOIN bnk_statement_import i ON i.id=b.import_id AND b.org_id=i.org_id JOIN fin_statutory_policy_version p ON p.org_id=b.org_id WHERE b.amount_minor=19634000 AND p.id='pol_00000000000000000000000099' AND p.policy_jcs='{\"catering\":{\"registers\":{\"001\":{\"fnNumber\":\"002\"}}}}' AND i.source_sha256='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'";
const LOT: &str = "SELECT count(*) FROM inv_cost_lot_state l JOIN inv_stock_movement m ON m.org_id=l.org_id AND m.id=l.movement_id JOIN doc_header d ON d.org_id=m.org_id AND d.id=m.basis_id WHERE l.id='lot_00000000000000000000000099' AND l.root_lot_id=l.id AND l.orig_qty_micro=m.qty_micro AND l.remaining_cost_minor=9900 AND d.total_minor=9900 AND d.ext='{}'";
fn history(stock: bool) -> Test<String> {
    let mut sql = format!(
        "{}; {} {} INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES('{ORG}','pol_00000000000000000000000099','2025-01-01',1,'{{\"catering\":{{\"registers\":{{\"001\":{{\"fnNumber\":\"002\"}}}}}}}}');",
        seed::RUBLE,
        include_str!("../fixtures/sibling/identities.sql"),
        seed::seed(&ORG.parse()?)?
            .replace("29390000", "19634000")
            .replace(
                "valid_from,recorded_at) VALUES",
                "valid_from,recorded_at,is_tax_tracked_nu) VALUES"
            )
            .replace("'2026-01-01',1);", "'2026-01-01',1,TRUE);")
    );
    if stock {
        sql.push_str(&format!("
        INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
        VALUES('{ORG}','acc_00000000000000000000000099',1,'41.01','RSBU','active','RUB','2024-01-01');
        INSERT INTO cst_record(org_id,id,entity_key,data_json,created_at,updated_at,is_sandbox) VALUES
        ('{ORG}','itm_00000000000000000000000099','item','{{}}',1,1,FALSE),
        ('{ORG}','sku_00000000000000000000000099','item_variant','{{\"itemId\":\"itm_00000000000000000000000099\"}}',1,1,FALSE),
        ('{ORG}','whs_00000000000000000000000099','warehouse','{{}}',1,1,FALSE);
        INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision,number,posted_by,posted_at)
        VALUES('{ORG}','doc_00000000000000000000000099',1,'inventory.receive',1,'2026-01-01','POSTED','RUB',9900,0,'UI','{{}}',1,'OLD','operator',1);
        INSERT INTO inv_stock_movement(id,org_id,item_id,item_variant_id,warehouse_id,custody,basis_id,qty_micro)
        VALUES('mov_00000000000000000000000099','{ORG}','itm_00000000000000000000000099','sku_00000000000000000000000099','whs_00000000000000000000000099','OWN','doc_00000000000000000000000099',1000000);
        INSERT INTO inv_cost_lot_state(id,org_id,item_id,item_variant_id,warehouse_id,custody,account_id,currency,method,movement_id,root_lot_id,lot_seq,orig_acquisition_date,orig_qty_micro,orig_cost_minor,orig_reserve_minor,remaining_qty_micro,remaining_cost_minor,remaining_reserve_minor)
        SELECT 'lot_00000000000000000000000099',m.org_id,item_id,item_variant_id,warehouse_id,custody,a.id,'RUB','FIFO',m.id,'lot_00000000000000000000000099',1,'2026-01-01',1000000,9900,0,1000000,9900,0 FROM inv_stock_movement m JOIN fin_account a ON a.org_id=m.org_id WHERE a.code='41.01' AND a.book_scope='RSBU';"));
    }
    Ok(sql)
}
fn archive(root: &Path, pg: bool, stock: bool) -> Test<String> {
    let file = if pg {
        "pg/0003_sdk_baseline_tables_paired_force_rls.sql"
    } else {
        "sqlite/0003_sdk_baseline_tables_strict.sql"
    };
    let sha = if stock { "12ea1318" } else { "096a187e" };
    let out = Command::new("git")
        .args(["show", &format!("{sha}:migrations/{file}")])
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = root.join(format!("{sha}.sql"));
    fs::write(&path, out.stdout)?;
    let blob = fs::read_to_string(path)?;
    assert_eq!(blob.contains("resto_shift_report ("), stock);
    assert!(!blob.contains("inv_short_position ("));
    Ok(blob
        .split_once("CREATE INDEX IF NOT EXISTS ref_direction_path_idx")
        .ok_or("schema boundary")?
        .0
        .to_owned())
}
async fn sqlite(path: &Path, old: Option<&str>, stock: bool) -> Test<Vec<String>> {
    let file = local(path, 7)?;
    let tx = file.begin_immediate_write().await?;
    let db = tx.conn()?;
    let n = |q: &str| db.query_row(q, [], |r| r.get::<_, i64>(0));
    assert_eq!(n("PRAGMA foreign_keys")?, 1);
    if let Some(ddl) = old {
        db.execute_batch(ddl)?;
        db.execute_batch(&history(stock)?)?;
        assert_eq!(n(HISTORY)?, 1);
        if stock {
            assert_eq!(n(LOT)?, 1);
        }
        adapters::tax::migrate(db)?;
    }
    for _ in 0..2 {
        adapters::apply_data_plane_migrations(db)?;
    }
    licensing::apply_sqlite_licensing_migrations(db)?;
    db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,writer_epoch INTEGER,active_lineage_id TEXT) STRICT; INSERT INTO _aifina_authority_state VALUES(1,1,'MAIN');")?;
    assert_eq!(n("SELECT count(*) FROM pragma_foreign_key_check")?, 0);
    let mut result=db.prepare(&format!("SELECT sql FROM sqlite_schema WHERE tbl_name IN {TABLES} AND sql IS NOT NULL AND type IN ('index','trigger') ORDER BY name"))?.query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
    let mut total = 0;
    for spec in aifina_schema_gen::baseline_table_specs()
        .iter()
        .filter(|s| TABLES.contains(&format!("'{}'", s.name)))
    {
        use aifina_schema_gen::DualDbDdlCompiler;
        total += 1;
        let name = spec.name;
        assert!(DualDbDdlCompiler::compile_pg19(spec)?.contains("install_paired_force_rls"));
        let compiled = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
        let installed: String =
            db.query_row("SELECT sql FROM sqlite_schema WHERE name=?1", [name], |r| {
                r.get(0)
            })?;
        for guard in compiled
            .lines()
            .map(str::trim)
            .filter(|s| s.starts_with("CHECK (") || s.starts_with("PRIMARY KEY"))
        {
            assert!(installed.contains(guard), "{name} {guard}");
        }
        let mut stmt = db.prepare(&format!("PRAGMA foreign_key_list({name})"))?;
        for row in stmt.query_map([], |r| {
            Ok(format!(
                "{name}:{}:{}:{}:{}",
                r.get::<_, String>(2)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?
            ))
        })? {
            result.push(row?);
        }
    }
    assert_eq!(total, 8);
    tx.commit()?;
    file.suspend_or_shutdown(true).await?;
    Ok(result
        .into_iter()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect())
}
async fn postgres(
    name: &'static str,
    old: Option<String>,
    stock: bool,
) -> Test<(TestDatabase, Vec<String>)> {
    let fresh = pg::PG19_SDK_BASELINE_TABLES_RLS_SQL
        .split_once("CREATE INDEX IF NOT EXISTS ref_direction_path_idx")
        .ok_or("schema boundary")?
        .0;
    let baseline = old.as_deref().unwrap_or(fresh);
    let (db, admin) =
        TestDatabase::with_baseline(name, false, &format!("{baseline}COMMIT;")).await?;
    if old.is_some() {
        let scope = pg::TenantPrologueCtx::from_verified_tenant_ctx(&context()?, 1, false)?;
        let mut tx = pg::TenantTx::begin(&admin, pg::TenantTxPrologue::write(scope)).await?;
        sqlx::raw_sql(AssertSqlSafe(history(stock)?))
            .execute(tx.conn())
            .await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(HISTORY)
                .fetch_one(tx.conn())
                .await?,
            1
        );
        if stock {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(LOT)
                    .fetch_one(tx.conn())
                    .await?,
                1
            );
        }
        tx.commit().await?;
    }
    sqlx::raw_sql("GRANT SET ON PARAMETER session_replication_role TO aifina_migrator WITH GRANT OPTION; ALTER ROLE aifina_migrator BYPASSRLS;").execute(&admin).await?;
    let pool = PgPool::connect(&db.dsn("aifina_migrator", "aifina_mig_pw")).await?;
    sqlx::raw_sql(pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
        .execute(&pool)
        .await?;
    if old.is_some() {
        for org in [ORG, OTHER] {
            database::seed_pg_org_and_accounts(&admin, TEN, org, 1, "ACTIVE", false).await?;
        }
        pg::adapters::tax::migrate(&pool).await?;
    }
    for _ in 0..2 {
        pg::apply_data_plane_p23_migrations(&pool)
            .await
            .map_err(|e| format!("{name} migration {e}"))?;
    }
    pool.close().await;
    sqlx::raw_sql("ALTER ROLE aifina_migrator NOBYPASSRLS; REVOKE GRANT OPTION FOR SET ON PARAMETER session_replication_role FROM aifina_migrator CASCADE;").execute(&admin).await?;
    let catalog:Vec<String>=sqlx::query_scalar(AssertSqlSafe(format!("SELECT indexdef FROM pg_indexes WHERE tablename IN {TABLES}
        UNION ALL SELECT pg_get_triggerdef(t.oid) FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid WHERE c.relname IN {TABLES} AND NOT t.tgisinternal
        UNION ALL SELECT c.relname||':'||pg_get_constraintdef(k.oid) FROM pg_constraint k JOIN pg_class c ON c.oid=k.conrelid WHERE c.relname IN {TABLES} AND k.convalidated ORDER BY 1"))).fetch_all(&admin).await?;
    let policies=format!("SELECT count(*) FROM (SELECT c.relname FROM pg_class c JOIN pg_policies p ON c.relname=p.tablename
        WHERE c.relname IN {TABLES} AND c.relrowsecurity AND c.relforcerowsecurity AND p.roles=ARRAY['axioma_app']::name[]
        GROUP BY c.relname HAVING count(DISTINCT p.permissive)=2) paired");
    assert_eq!(
        sqlx::query_scalar::<_, i64>(AssertSqlSafe(policies))
            .fetch_one(&admin)
            .await?,
        8
    );
    admin.close().await;
    Ok((db, catalog))
}
pub(super) async fn upgrade(root: &Path, pg: bool) -> Test<[Option<TestDatabase>; 2]> {
    let fresh = if pg {
        postgres("fresh", None, false).await?.1
    } else {
        sqlite(&root.join("fresh.db"), None, false).await?
    };
    let mut catalogs = [None, None];
    for (stock, name) in [(false, "restaurant"), (true, DB)] {
        let selected = &mut catalogs[usize::from(stock)];
        let old = archive(root, pg, stock)?;
        let catalog = if pg {
            let (db, result) = postgres(name, Some(old), stock).await?;
            *selected = Some(db);
            result
        } else {
            sqlite(&root.join(name), Some(&old), stock).await?
        };
        for (a, b) in catalog.iter().zip(&fresh) {
            assert_eq!(a, b, "{name}");
        }
        assert_eq!(catalog.len(), fresh.len());
        let h = Host::open(root, name, selected.as_ref()).await?;
        h.expect(HISTORY, 1).await?;
        let data = h.one(&format!("SELECT policy_jcs FROM fin_statutory_policy_version WHERE org_id='{ORG}' AND id='pol_00000000000000000000000099'")).await?;
        assert_eq!(
            jcs_sha256_hex(&serde_json::from_str::<Value>(&data)?)?,
            "e739a3b0dfb3012fe9911e43033881e3036dfca4c09171699b7f889c42c832e4"
        );
        if stock {
            h.expect(LOT, 1).await?;
        }
        h.shutdown().await?;
    }
    Ok(catalogs)
}
pub(super) async fn isolation(h: &Host) -> Test {
    for table in TABLES.trim_matches(['(', ')']).split(',') {
        let table = table.trim_matches('\'');
        let total = h
            .one(&format!(
                "SELECT CAST(count(*) AS TEXT) FROM {table} WHERE org_id='{ORG}'"
            ))
            .await?;
        assert!(total.parse::<usize>()? > 0, "empty owner scope: {table}");
        if h.server.is_none() {
            h.count(&format!("{table} WHERE org_id='{OTHER}'"), 0)
                .await?;
        }
    }
    let Some(server) = &h.server else {
        return Ok(());
    };
    let stranger = journal_host::ctx();
    database::seed_pg_org_and_accounts(
        &server.admin,
        stranger.tenant_id.as_str(),
        stranger.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    for c in [
        stranger,
        TenantCtx {
            org_id: OTHER.parse()?,
            ..context()?
        },
    ] {
        for table in TABLES.trim_matches(['(', ')']).split(',') {
            let table = table.trim_matches('\'');
            let mut tx = server.tx(&c).await?;
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT pg_has_role(current_user,'axioma_app','member')"
                )
                .fetch_one(tx.conn())
                .await?
            );
            assert_eq!(
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table}"
                )))
                .fetch_one(tx.conn())
                .await?,
                0
            );
            let e = sqlx::query(AssertSqlSafe(format!(
                "INSERT INTO {table}(org_id,id) VALUES($1,$2)"
            )))
            .bind(ORG)
            .bind("ext_00000000000000000000000999")
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign insert accepted")?;
            assert_eq!(
                e.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("42501"),
                "{table}: {e}"
            );
        }
    }
    Ok(())
}
