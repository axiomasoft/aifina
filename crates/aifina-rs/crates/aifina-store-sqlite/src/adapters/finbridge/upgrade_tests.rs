use super::tests::TestResult;
use rusqlite::Connection;
use std::io::{Cursor, Read};
pub(super) const BASELINE: &str =
    include_str!("../../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");

pub(super) fn objects(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name LIKE 'finbridge_%' AND sql IS NOT NULL ORDER BY name")?.query_map([],|r|r.get(0))?.collect()
}
#[test]
fn populated_predecessor_installs_the_fresh_schema_twice() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("predecessor.db");
    // Exact 0003 issued at f45893b, including existing triggers and indexes.
    let mut previous = String::new();
    zip::ZipArchive::new(Cursor::new(include_bytes!(
        "../../../sql/finbridge/tests/predecessor.zip"
    )))?
    .by_name("baseline.sql")?
    .read_to_string(&mut previous)?;
    {
        let mut old = Connection::open(&path)?;
        old.pragma_update(None, "foreign_keys", true)?;
        let old = old.transaction()?;
        old.execute_batch(&previous)?;
        // This deployment had admission and CDC enabled on the predecessor tables.
        crate::adapters::schema_upgrade::install_predecessor_cdc(&old)?;
        old.execute("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES ('cur_01ARZ3NDEKTSV4RRFFQ69G5FAV','EUR','978',2,'HALF_UP','HALF_UP',1)",[])?;
        assert!(objects(&old)?.is_empty());
        old.commit()?;
    }
    let fresh = Connection::open_in_memory()?;
    fresh.execute_batch(BASELINE)?;
    fresh.execute_batch(crate::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)?;
    let expected = objects(&fresh)?;
    assert!(
        expected
            .iter()
            .any(|sql| sql.contains("trg_finbridge_stream_cdc_ins"))
    );
    for _ in 0..2 {
        let mut reopened = Connection::open(&path)?;
        reopened.pragma_update(None, "foreign_keys", true)?;
        let tx = reopened.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        crate::adapters::apply_data_plane_migrations(&tx)?;
        assert_eq!(objects(&tx)?, expected);
        for table in [
            "seam_attendance_inbox",
            "pay_timesheet_t13",
            "pay_retro_recalc_queue",
            "hr_position_occupancy",
            "hr_pay_period_tranche",
            "inv_stock_movement",
            "inv_unbilled_receipt_link",
            "procurement_contract",
            "procurement_event_log",
            "treasury_shield_incident",
        ] {
            let triggers = |db: &Connection| -> rusqlite::Result<Vec<String>> {
                db.prepare("SELECT sql FROM sqlite_schema WHERE type='trigger' AND tbl_name=?1 ORDER BY name")?
                    .query_map([table], |row| row.get(0))?.collect()
            };
            let expected = triggers(&fresh)?;
            assert!(
                expected.iter().any(|sql| sql.contains("_cdc_ins")),
                "{table}"
            );
            assert!(
                expected
                    .iter()
                    .any(|sql| sql.contains("_write_admission_ins")),
                "{table}"
            );
            assert_eq!(triggers(&tx)?, expected, "{table}");
        }
        for spec in aifina_schema_gen::finbridge_tables::tables() {
            let (strict,refs):(bool,i64)=tx.query_row("SELECT strict,(SELECT count(*) FROM pragma_foreign_key_list($1)) FROM pragma_table_list WHERE name=$1",[spec.name],|r|Ok((r.get(0)?,r.get(1)?)))?;
            assert!(strict && refs > 0);
        }
        let name: String = tx.query_row(
            "SELECT numeric_code FROM ref_currency WHERE code='EUR'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(name, "978");
        tx.commit()?;
    }
    Ok(())
}
