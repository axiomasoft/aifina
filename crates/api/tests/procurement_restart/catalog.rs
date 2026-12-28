use super::*;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use std::{fs, process::Command};

const TABLES: &str = "('procurement_contract','procurement_event_log','treasury_shield_incident')";
const HISTORY: &str = "SELECT count(*) FROM bnk_statement_tx t JOIN bnk_statement_import i ON i.id=t.import_id AND i.org_id=t.org_id
 JOIN bnk_account a ON a.id=t.account_id AND a.org_id=t.org_id JOIN bnk_connection b ON b.id=a.connection_id AND b.org_id=a.org_id
 JOIN cat_contract c ON c.org_id=t.org_id JOIN fin_account_version v ON v.org_id=c.org_id
 WHERE t.id='pay_00000000000000000000000008' AND t.amount_minor=366000000 AND i.source_sha256='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
 AND c.id='cnt_00000000000000000000000001' AND v.code='LEGACY' AND v.name_i18n='{}'";
fn history() -> Check<String> {
    use aifina_treasury::dedup::{StatementScope, econ_fp_sha256};
    let scope = StatementScope {
        org: ORG.parse()?,
        account: BANK.parse()?,
    };
    let advance = serde_json::from_value(serde_json::json!({
        "externalEntryId":"","status":"POSTED_SETTLED","bookingDate":DAY,
        "amount":{"minor":"366000000","currency":"RUB"},"isCredit":true,
        "counterpartyName":"Buyer","counterpartyInn":"7707654321","purpose":"Advance","occurrenceSeq":0
    }))?;
    let fingerprint = econ_fp_sha256(&scope, &advance)?;
    let base = include_str!("../fixtures/sibling/identities.sql");
    Ok(format!("
    INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_00000000000000000000000001','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING; {base}
    INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
    VALUES('{ORG}','pty_00000000000000000000000001',1,'COMPANY','Buyer','buyer','{{}}',TRUE,FALSE,'/');
    INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
    VALUES('{ORG}','cnt_00000000000000000000000001',1,'pty_00000000000000000000000001','1','2026-01-01','RUB',TRUE);
    INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
    VALUES('{ORG}','acc_00000000000000000000000001',1,'LEGACY','RSBU','active','RUB','2026-01-01');
    INSERT INTO fin_account_version(org_id,id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
    VALUES('{ORG}','acv_00000000000000000000000001','acc_00000000000000000000000001','LEGACY',1,'balance','active',TRUE,'{{}}','/','2026-01-01',1);
    INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref,expires_at_ms) VALUES('{ORG}','{BANK}','tochka','sec_00000000000000000000000001',4000000000000);
    INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{ORG}','{BANK}','{BANK}','{ACCOUNT}','044525225','RUB');
    INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES('{ORG}','{BANK}','{BANK}','{}','{DAY}','{DAY}');
    INSERT INTO bnk_statement_tx(id,org_id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
    VALUES('pay_00000000000000000000000008','{ORG}','{BANK}','{BANK}','{DAY}',366000000,'RUB',TRUE,FALSE,'{}',0,'{}:0','POSTED_SETTLED','Buyer','7707654321','Advance');","a".repeat(64),fingerprint,fingerprint))
}
fn archive(root: &Path, pg: bool) -> Check<String> {
    let file = if pg {
        "pg/0003_sdk_baseline_tables_paired_force_rls.sql"
    } else {
        "sqlite/0003_sdk_baseline_tables_strict.sql"
    };
    let output = Command::new("git")
        .args(["show", &format!("e65db43e:migrations/{file}")])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let path = root.join("baseline.sql");
    fs::write(&path, output.stdout)?;
    let blob = fs::read_to_string(path)?;
    assert!(!blob.contains("CREATE TABLE IF NOT EXISTS procurement_contract"));
    let (tables, _) = blob
        .split_once("CREATE INDEX IF NOT EXISTS ref_direction_path_idx")
        .ok_or("schema boundary")?;
    Ok(tables.to_owned())
}
async fn sqlite(path: &Path, old: Option<&str>) -> Check<Vec<String>> {
    let host = local(path, 7)?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let n = |q: &str| db.query_row(q, [], |r| r.get::<_, i64>(0));
    assert_eq!(n("PRAGMA foreign_keys")?, 1);
    if let Some(ddl) = old {
        db.execute_batch(ddl)?;
        assert_eq!(
            n(&format!(
                "SELECT count(*) FROM sqlite_schema WHERE name IN {TABLES}"
            ))?,
            0
        );
        db.execute_batch(&history()?)?;
        assert_eq!(n(HISTORY)?, 1);
        adapters::tax::migrate(db)?;
    }
    for _ in 0..2 {
        adapters::apply_data_plane_migrations(db)?;
    }
    if old.is_some() {
        assert_eq!(n(HISTORY)?, 1);
    }
    db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,writer_epoch INTEGER,active_lineage_id TEXT) STRICT; INSERT INTO _aifina_authority_state VALUES(1,1,'MAIN');")?;
    assert_eq!(n("SELECT count(*) FROM pragma_foreign_key_check")?, 0);
    let sql = format!(
        "SELECT sql FROM sqlite_schema WHERE tbl_name IN {TABLES}
        AND type IN ('index','trigger') AND sql IS NOT NULL ORDER BY name"
    );
    let mut catalog = db
        .prepare(&sql)?
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    for (name, total) in [
        ("procurement_contract", 7),
        ("procurement_event_log", 5),
        ("treasury_shield_incident", 3),
    ] {
        let installed: String =
            db.query_row("SELECT sql FROM sqlite_schema WHERE name=?1", [name], |r| {
                r.get(0)
            })?;
        let specs = baseline_table_specs();
        let spec = specs
            .iter()
            .find(|t| t.name == name)
            .ok_or("missing spec")?;
        let compiled = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
        for line in compiled
            .lines()
            .map(str::trim)
            .filter(|s| s.contains("CHECK (") || s.starts_with("PRIMARY KEY"))
        {
            // The archived bank migration uses a length-only ID guard. Fresh
            // metadata also enforces the ULID alphabet from the current SDK.
            if old.is_some() && line.contains(" BETWEEN 30 AND 31 AND instr(") {
                let col = line.split_whitespace().next().ok_or("missing column")?;
                assert!(installed.contains(&format!("length({col}) BETWEEN 30 AND 31")));
            } else {
                assert!(installed.contains(line), "{name}: {line}");
            }
        }
        let keys = db
            .prepare(&format!("PRAGMA foreign_key_list({name})"))?
            .query_map([], |r| {
                Ok(format!(
                    "{}:{}:{}:{}",
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(keys.len(), total, "{keys:?}");
        catalog.extend(keys);
    }
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    Ok(catalog
        .into_iter()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect())
}
async fn postgres(name: &'static str, old: Option<String>) -> Check<(TestDatabase, Vec<String>)> {
    let fresh = pg::PG19_SDK_BASELINE_TABLES_RLS_SQL
        .split_once("CREATE INDEX IF NOT EXISTS ref_direction_path_idx")
        .ok_or("schema boundary")?
        .0;
    let baseline = old.as_deref().unwrap_or(fresh);
    let (db, admin) =
        TestDatabase::with_baseline(name, false, &format!("{baseline}COMMIT;")).await?;
    if old.is_some() {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                "SELECT count(*) FROM pg_class WHERE relname IN {TABLES}"
            )))
            .fetch_one(&admin)
            .await?,
            0
        );
        let scope = pg::TenantPrologueCtx::from_verified_tenant_ctx(&context()?, 1, false)?;
        let mut tx = pg::TenantTx::begin(&admin, pg::TenantTxPrologue::write(scope)).await?;
        sqlx::raw_sql(AssertSqlSafe(history()?))
            .execute(tx.conn())
            .await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(HISTORY)
                .fetch_one(tx.conn())
                .await?,
            1
        );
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
    assert_eq!(
        catalog
            .iter()
            .filter(|s| s.contains("FOREIGN KEY (org_id,"))
            .count(),
        6
    );
    let policies=format!("SELECT count(*) FROM (SELECT c.relname FROM pg_class c JOIN pg_policies p ON c.relname=p.tablename
        WHERE c.relname IN {TABLES} AND c.relrowsecurity AND c.relforcerowsecurity AND p.roles=ARRAY['axioma_app']::name[]
        GROUP BY c.relname HAVING count(DISTINCT p.permissive)=2) paired");
    assert_eq!(
        sqlx::query_scalar::<_, i64>(AssertSqlSafe(policies))
            .fetch_one(&admin)
            .await?,
        3
    );
    admin.close().await;
    Ok((db, catalog))
}
pub(super) async fn upgrade(root: &Path, pg: bool) -> Check<Option<TestDatabase>> {
    let old = archive(root, pg)?;
    for spec in baseline_table_specs()
        .iter()
        .filter(|s| TABLES.contains(s.name))
    {
        assert!(DualDbDdlCompiler::compile_sqlite_strict(spec)?.contains("STRICT"));
        assert!(DualDbDdlCompiler::compile_pg19(spec)?.contains("install_paired_force_rls"));
    }
    if pg {
        let (db, catalog) = postgres(DB, Some(old)).await?;
        let fresh = postgres("fresh", None).await?.1;
        for (a, b) in catalog.iter().zip(&fresh) {
            assert_eq!(a, b);
        }
        assert_eq!(catalog.len(), fresh.len());
        Ok(Some(db))
    } else {
        let actual = sqlite(&root.join("ledger.db"), Some(&old)).await?;
        let expected = sqlite(&root.join("fresh.db"), None).await?;
        for (a, b) in actual.iter().zip(&expected) {
            assert_eq!(a, b);
        }
        assert_eq!(actual.len(), expected.len());
        Ok(None)
    }
}
pub(super) async fn isolation(h: &Host) -> Check {
    assert_eq!(
        h.one(&HISTORY.replace("count(*)", "CAST(count(*) AS TEXT)"))
            .await?,
        "1"
    );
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
        for (table, cols, values) in [
            (
                "procurement_contract",
                "tenant_id,external_uuid,local_contract_id,regime,mode,role,registry_number,igk_code,contract_total_minor,advance_target_minor,bid_security_minor,allowlist_jcs,effective_on,updated_at_ms,status",
                "'ten_00000000000000000000000001','foreign',$2,'44FZ','TREASURY_LS_44FZ','HEAD_CONTRACTOR','1','00000000000000000001',1,0,0,'[]','2026-04-14',1,'BID_LOCKED'",
            ),
            (
                "procurement_event_log",
                "contract_id,event_kind,digest,recorded_at_ms,result_jcs",
                "$2,'CONTRACT_AWARDED',repeat('a',64),1,'{}'",
            ),
            (
                "treasury_shield_incident",
                "statement_tx_id,reason,category,status",
                "$2,'foreign','IGK_EXTERNAL_VIOLATION','OPEN'",
            ),
        ] {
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
                "INSERT INTO {table}(org_id,id,{cols}) VALUES($1,$2,{values})"
            )))
            .bind(ORG)
            .bind("ext_00000000000000000000000999")
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign write succeeded")?;
            assert_eq!(
                e.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("42501"),
                "{e}"
            );
        }
    }
    Ok(())
}
