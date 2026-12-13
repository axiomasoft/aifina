use super::*;
use aifina_testkit::month_close_fixtures::seed_p36_journal_and_fx_history_sql;
use std::{fmt::Write, fs, process::Command};

const TABLES: &str = "('seam_attendance_inbox','pay_timesheet_t13','pay_retro_recalc_queue')";
const HISTORY:&str="SELECT count(*) FROM fin_posting_group g JOIN fin_entry_seal e ON e.org_id=g.org_id AND e.entry_id=g.entry_id
    JOIN fin_fx_revaluation f ON f.org_id=g.org_id AND f.bu_entry_id=e.entry_id
    WHERE g.sequence=37 AND g.payload='{}' AND e.entry_id='jrn_01J00000000000000000000001'
    AND g.id='jrn_01J00000000000000000000002' AND f.id='fxr_01J00000000000000000000001'
    AND f.pack_sha256='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
    AND f.rule_snapshot_hash='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'";
const LINKS: &str = "SELECT count(*) FROM hr_employment e JOIN ext_identity_link l ON e.org_id=l.org_id AND e.id=l.internal_id WHERE l.valid_from=1767225600000 AND l.entity_kind='employment'";
fn archive(dir: &Path, pg: bool) -> Check<String> {
    let file = if pg {
        "pg/0003_sdk_baseline_tables_paired_force_rls.sql"
    } else {
        "sqlite/0003_sdk_baseline_tables_strict.sql"
    };
    let output = Command::new("git")
        .args(["show", &format!("f4bd941a:migrations/{file}")])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let path = dir.join("archive.sql");
    fs::write(&path, output.stdout)?;
    Ok(fs::read_to_string(path)?)
}
fn history(pg: bool) -> Check<String> {
    let mut sql = include_str!("../fixtures/sibling/identities.sql").to_string();
    sql.push_str(&seed_p36_journal_and_fx_history_sql(pg));
    writeln!(
        sql,
        "INSERT INTO fin_journal_sequence(org_id,committed_seq) VALUES('{ORG}',37);"
    )?;
    let blob = if pg { "decode('01','hex')" } else { "X'01'" };
    writeln!(
        sql,
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES('{ORG}','{DIR}',1,'Sales','sales',TRUE,'/');"
    )?;
    for n in 0..80 {
        let name = if n == 0 {
            "employee".into()
        } else {
            format!("worker-{n}")
        };
        writeln!(sql,"INSERT INTO hr_pii_vault(id,org_id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES('vlt_{n:026}','{ORG}','per_{n:026}','{n:064}',{blob},1);
            INSERT INTO hr_person(id,org_id,hr_pii_vault_id,snils_blind_idx,created_at) VALUES('per_{n:026}','{ORG}','vlt_{n:026}','{n:064}',1);
            INSERT INTO hr_employment(id,org_id,person_id,direction_id,employment_kind,is_executive_secret,hired_on,created_at) VALUES('emp_{n:026}','{ORG}','per_{n:026}','{DIR}','PRIMARY_TD',TRUE,'2026-01-01',1);
            INSERT INTO ext_identity_link(id,org_id,created_at,external_system,external_id,entity_kind,internal_id,valid_from) VALUES('ext_{n:026}','{ORG}',1,'SIBLING','{name}','employment','emp_{n:026}',1767225600000);")?;
    }
    writeln!(sql,"INSERT INTO ext_identity_alias(org_id,id,external_system,entity_kind,alias_external_id,canonical_link_id,canonical_internal_ulid,merged_at,created_at)
        VALUES('{ORG}','ext_00000000000000000000000999','SIBLING','employment','old-name','ext_00000000000000000000000000','emp_00000000000000000000000000',1775001600000,1);
        INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,amount_minor,created_at)
        VALUES('pcr_00000000000000000000000001','{ORG}','per_00000000000000000000000000','emp_00000000000000000000000000','{DIR}','2026-04','2026-04','2026-04-01','2026-04-30','SALARY',1,'2000','RES_MAIN_5STEP',12500,1);")?;
    Ok(sql)
}
fn sqlite_catalog(db: &rusqlite::Connection) -> Check<Vec<String>> {
    assert_eq!(count(db, "PRAGMA foreign_keys")?, 1);
    assert_eq!(
        count(db, "SELECT count(*) FROM pragma_foreign_key_check")?,
        0
    );
    let mut stmt=db.prepare(&format!("SELECT type||':'||name||':'||sql FROM sqlite_schema WHERE tbl_name IN {TABLES} AND sql IS NOT NULL ORDER BY name"))?;
    let mut rows = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    for (table, total) in [
        ("seam_attendance_inbox", 4),
        ("pay_timesheet_t13", 6),
        ("pay_retro_recalc_queue", 6),
    ] {
        let mut stmt = db.prepare(&format!("PRAGMA foreign_key_list({table})"))?;
        let fks = stmt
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
        assert_eq!(fks.len(), total);
        rows.extend(fks);
    }
    Ok(rows)
}
fn migrate_file(db: &rusqlite::Connection, old: Option<&str>) -> Check<Vec<String>> {
    // Use the archived table section. The lifecycle host reserves installation of the
    // supplementary journal/settlement guards for the production migrations below.
    assert_eq!(count(db, "PRAGMA foreign_keys")?, 1);
    if let Some(ddl) = old {
        db.execute_batch(
            ddl.split_once("CREATE INDEX IF NOT EXISTS ref_direction_path_idx")
                .ok_or("schema boundary")?
                .0,
        )
        .map_err(|e| format!("baseline {e}"))?;
        assert_eq!(
            count(
                db,
                &format!("SELECT count(*) FROM sqlite_schema WHERE name IN {TABLES}")
            )?,
            0
        );
        db.execute_batch(&history(false)?)?;
        assert_eq!(count(db, HISTORY)?, 1);
        assert_eq!(count(db, LINKS)?, 80);
        // Upgrade the archived bank tables before the metadata pass creates current indexes.
        adapters::tax::migrate(db)?;
    }
    for _ in 0..2 {
        adapters::apply_data_plane_migrations(db)?;
    }
    licensing::apply_sqlite_licensing_migrations(db)?;
    db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,writer_epoch INTEGER,active_lineage_id TEXT) STRICT; INSERT INTO _aifina_authority_state VALUES(1,1,'local');")?;
    sqlite_catalog(db)
}
async fn pg_catalog(pool: &PgPool) -> Check<Vec<String>> {
    let sql=format!("SELECT indexdef FROM pg_indexes WHERE tablename IN {TABLES}
        UNION ALL SELECT pg_get_triggerdef(t.oid) FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid WHERE c.relname IN {TABLES} AND NOT t.tgisinternal
        UNION ALL SELECT c.relname||':'||pg_get_constraintdef(k.oid) FROM pg_constraint k JOIN pg_class c ON c.oid=k.conrelid WHERE c.relname IN {TABLES} AND k.convalidated ORDER BY 1");
    let rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_all(pool)
        .await?;
    assert_eq!(
        rows.iter()
            .filter(|s| s.contains("FOREIGN KEY (org_id,") && s.contains("(org_id, id)"))
            .count(),
        8
    );
    let policies=format!("SELECT count(*) FROM (SELECT c.relname FROM pg_class c JOIN pg_policies p ON c.relname=p.tablename
        WHERE c.relname IN {TABLES} AND c.relrowsecurity AND c.relforcerowsecurity AND p.roles=ARRAY['axioma_app']::name[]
        GROUP BY c.relname HAVING count(DISTINCT p.permissive)=2) paired");
    assert_eq!(
        sqlx::query_scalar::<_, i64>(AssertSqlSafe(policies))
            .fetch_one(pool)
            .await?,
        3
    );
    Ok(rows)
}
async fn migrate_pg(pg: &TestPg19, name: &str, old: Option<&str>) -> Check<Vec<String>> {
    let admin = PgPool::connect(&pg.dsn(name, "postgres", "metadata_admin")).await?;
    let tables = old
        .unwrap_or(pg::PG19_SDK_BASELINE_TABLES_RLS_SQL)
        .split_once("CREATE INDEX IF NOT EXISTS ref_direction_path_idx")
        .ok_or("schema boundary")?
        .0;
    for ddl in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        "ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime'; ALTER ROLE aifina_migrator PASSWORD 'migration_test'; GRANT SET ON PARAMETER session_replication_role TO aifina_migrator WITH GRANT OPTION;",
        pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        &format!("{tables}COMMIT;"),
        pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_string()))
            .execute(&admin)
            .await?;
    }
    if old.is_some() {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                "SELECT count(*) FROM pg_class WHERE relname IN {TABLES}"
            )))
            .fetch_one(&admin)
            .await?,
            0
        );
        sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
            VALUES('cur_00000000000000000000000001','RUB','643',2,'HALF_UP','HALF_UP',1),
                  ('cur_00000000000000000000000002','USD','840',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING").execute(&admin).await?;
        let scope = pg::TenantPrologueCtx::from_verified_tenant_ctx(&context()?, 1, false)?;
        let mut seed = pg::TenantTx::begin(&admin, pg::TenantTxPrologue::write(scope)).await?;
        sqlx::raw_sql(AssertSqlSafe(history(true)?))
            .execute(seed.conn())
            .await?;
        seed.commit().await?;
        for (sql, n) in [(HISTORY, 1), (LINKS, 80)] {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(sql).fetch_one(&admin).await?,
                n
            );
        }
        sqlx::query("CREATE DATABASE fresh").execute(&admin).await?;
    }
    // Cross-organization filing recovery explicitly fails if RLS hides predecessor rows.
    // Grant this only during installation in this isolated container.
    sqlx::query("ALTER ROLE aifina_migrator BYPASSRLS")
        .execute(&admin)
        .await?;
    let migrator = PgPool::connect(&pg.dsn(name, "aifina_migrator", "migration_test")).await?;
    sqlx::raw_sql(pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
        .execute(&migrator)
        .await?;
    if old.is_some() {
        for org in [ORG, OTHER] {
            database::seed_pg_org_and_accounts(
                &admin,
                context()?.tenant_id.as_str(),
                org,
                1,
                "ACTIVE",
                false,
            )
            .await?;
        }
    }
    if old.is_some() {
        pg::adapters::tax::migrate(&migrator).await?;
    }
    for pass in 1..=2 {
        pg::apply_data_plane_p23_migrations(&migrator)
            .await
            .map_err(|e| format!("{name} migration {pass} {e}"))?;
    }
    migrator.close().await;
    sqlx::raw_sql("ALTER ROLE aifina_migrator NOBYPASSRLS; REVOKE GRANT OPTION FOR SET ON PARAMETER session_replication_role FROM aifina_migrator CASCADE;").execute(&admin).await?;
    let rows = pg_catalog(&admin).await?;
    admin.close().await;
    Ok(rows)
}
pub(super) async fn connect(server: Option<&TestPg19>) -> Check<Option<Server>> {
    let Some(pg) = server else { return Ok(None) };
    let runtime = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "metadata_runtime")).await?;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    Ok(Some(Server { runtime, admin }))
}
pub(super) async fn upgrade(dir: &Path, path: &Path, server: Option<&TestPg19>) -> Check<Host> {
    let file = local(path, 7)?;
    let old = archive(dir, server.is_some())?;
    if let Some(pg) = server {
        let upgraded = migrate_pg(pg, DB, Some(&old)).await?;
        assert_eq!(upgraded, migrate_pg(pg, "fresh", None).await?);
    } else {
        let fresh = local(&dir.join("fresh.db"), 8)?;
        let tx = fresh.begin_immediate_write().await?;
        let expected = migrate_file(tx.conn()?, None).map_err(|e| format!("fresh {e}"))?;
        tx.commit()?;
        fresh.suspend_or_shutdown(true).await?;
        let tx = file.begin_immediate_write().await?;
        assert_eq!(
            migrate_file(tx.conn()?, Some(&old)).map_err(|e| format!("upgrade {e}"))?,
            expected
        );
        tx.commit()?;
    }
    let host = Host {
        file,
        server: connect(server).await?,
    };
    host.expect(HISTORY, 1).await?;
    host.expect(LINKS, 80).await?;
    Ok(host)
}
