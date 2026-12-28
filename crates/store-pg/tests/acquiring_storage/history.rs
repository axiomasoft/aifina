//! Exercise the locked forward installers on independent predecessor schemas.
use super::*;

fn prior(baseline: &str, pg: bool, rows: bool, org: &OrgId) -> Test<String> {
    let (name, snapshot) = if pg {
        ("public.", include_str!("prior_pg.sql"))
    } else {
        ("", include_str!("prior_sqlite.sql"))
    };
    let (start, _) = baseline
        .split_once(&format!(
            "CREATE TABLE IF NOT EXISTS {name}bnk_acquiring_batch ("
        ))
        .ok_or("batch")?;
    let end = baseline
        .find(&format!(
            "CREATE TABLE IF NOT EXISTS {name}trs_bdds_limit ("
        ))
        .ok_or("after slips")?;
    let mut sql = format!(
        "{start}{}{}",
        if rows { snapshot } else { "" },
        &baseline[end..]
    );
    sql.push_str(RUBLE);
    sql.push(';');
    sql.push_str(&format!("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}',1,'Bank','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}');"));
    let seed = seed(org)?;
    sql.push_str(
        seed.split_once("INSERT INTO bnk_statement_import")
            .ok_or("account")?
            .0,
    );
    if rows {
        sql.push_str(&format!("INSERT INTO bnk_acquiring_batch(org_id,id,account_id,settlement_date,currency_code,status,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor,refunds_minor) VALUES('{org}','pay_01J00000000000000000000014','{ACCOUNT}','2026-04-13','RUB','REGISTERED',100,80,10,10,0,10);
        INSERT INTO bnk_acquiring_receipt(org_id,id,account_id,shift_id,closed_on,currency_code,gross_minor,expected_minor,network_id,batch_id) VALUES('{org}','doc_01J00000000000000000000015','{ACCOUNT}','doc_01J00000000000000000000016','2026-04-13','RUB',100,90,'old','pay_01J00000000000000000000014');
        INSERT INTO bnk_acquiring_slip(org_id,id,batch_id,provider_slip_id,is_sbp,network_id,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor) VALUES('{org}','pay_01J00000000000000000000017','pay_01J00000000000000000000014','legacy',TRUE,'old',100,90,10,10,0);"));
    }
    Ok(sql)
}
const PRESERVED:&str="SELECT count(*) FROM bnk_acquiring_batch b JOIN bnk_acquiring_receipt r ON r.org_id=b.org_id AND r.batch_id=b.id JOIN bnk_acquiring_slip s ON s.org_id=b.org_id AND s.batch_id=b.id
 WHERE b.id='pay_01J00000000000000000000014' AND b.net_minor=80 AND b.refunds_minor=10 AND b.channel_kind IS NULL AND s.evidence_jcs IS NULL AND r.evidence_jcs IS NULL AND r.network_id='old' AND s.network_id='old' AND r.id='doc_01J00000000000000000000015' AND s.id='pay_01J00000000000000000000017'";

#[test]
fn existing_accounts_survive_register_install() -> Test {
    for rows in [true, false] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("prior.db");
        let mut db = rusqlite::Connection::open(&path)?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        let setup = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        setup.execute_batch(&prior(
            include_str!("../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
            false,
            rows,
            &OrgId::generate(),
        )?)?;
        setup.commit()?;
        for _ in 0..2 {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            aifina_store_sqlite::adapters::tax::migrate(&tx)?;
            tx.commit()?;
        }
        drop(db);
        let db = rusqlite::Connection::open(&path)?;
        for (sql, n) in [
            (PRESERVED, i64::from(rows)),
            ("SELECT count(*) FROM pragma_foreign_key_check", 0),
            (
                "SELECT count(*) FROM pragma_index_list('bnk_acquiring_slip') WHERE name='bnk_acquiring_claim_uq' AND \"unique\"=1",
                1,
            ),
        ] {
            assert_eq!(db.query_row(sql, [], |r| r.get::<_, i64>(0))?, n);
        }
    }
    Ok(())
}
pub(super) async fn pg_upgrade(pg: &TestPg19, admin: &PgPool, c: &TenantCtx) -> Test {
    use aifina_store_pg::*;
    for (db, rows) in [("prior_bank", true), ("prior_account", false)] {
        sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {db}")))
            .execute(admin)
            .await?;
        let dsn = pg.dsn(db, "postgres", "metadata_admin");
        let pool = PgPool::connect(&dsn).await?;
        for ddl in [
            include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql")
                .to_owned(),
            PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.into(),
            prior(PG19_SDK_BASELINE_TABLES_RLS_SQL, true, rows, &c.org_id)?,
            DATA_PLANE_IDEMPOTENCY_DDL_SQL.into(),
        ] {
            sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&pool).await?;
        }
        apply_data_plane_p23_migrations(&pool).await?;
        aifina_store_pg::adapters::tax::migrate(&pool).await?;
        pool.close().await;
        let pool = PgPool::connect(&dsn).await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(PRESERVED)
                .fetch_one(&pool)
                .await?,
            i64::from(rows)
        );
        assert!(sqlx::query_scalar::<_,bool>("SELECT indisunique FROM pg_index WHERE indexrelid='public.bnk_acquiring_claim_uq'::regclass").fetch_one(&pool).await?);
        pool.close().await;
    }
    Ok(())
}
