use super::tests::TestResult;
use rusqlite::Connection;
use std::io::{Cursor, Read};
pub(super) const BASELINE: &str =
    include_str!("../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");

pub(super) fn objects(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name LIKE 'finbridge_%' AND sql IS NOT NULL ORDER BY name")?.query_map([],|r|r.get(0))?.collect()
}
// The released 0003 file predates the SDK's strict ULID check. Only tables
// created or rebuilt by a forward install get the additional predicate.
// Keep every other byte of the independent baseline, including FK and CDC SQL.
pub(super) fn expected_objects(
    fresh: &Connection,
    created: &[&str],
) -> rusqlite::Result<Vec<String>> {
    let mut expected = objects(fresh)?;
    assert_eq!(expected.len(), 134);
    for table in created {
        let header = format!("CREATE TABLE {table} (");
        let sql = expected
            .iter_mut()
            .find(|sql| sql.starts_with(&header))
            .unwrap();
        for column in [
            "id",
            "org_id",
            "tenant_id",
            "stream_id",
            "quarantine_id",
            "posting_group_id",
            "buyer_party_id",
            "contract_id",
            "entry_id",
            "line_id",
            "open_item_id",
            "fx_revaluation_id",
        ] {
            let length = format!("length({column}) BETWEEN 30 AND 31");
            let strict = format!(
                "{length} AND instr({column}, char(0)) = 0 AND \
                ({column} GLOB '[a-z][a-z][a-z]_[0-7]*' OR {column} GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') \
                AND substr({column}, -27, 1) = '_' AND substr({column}, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'"
            );
            *sql = sql.replace(&length, &strict);
        }
    }
    Ok(expected)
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
    crate::adapters::schema_upgrade::install_baseline_cdc(&fresh)?;
    let expected = expected_objects(
        &fresh,
        &[
            "finbridge_stream",
            "finbridge_economic_identity",
            "finbridge_quarantine",
            "finbridge_delivery",
            "finbridge_inbox_fact",
            "finbridge_fact_posting_group",
            "finbridge_balance",
            "finbridge_deferred_rev_schedule",
            "finbridge_installment",
            "finbridge_schedule_adjustment",
            "finbridge_recognition",
            "finbridge_posting_provenance",
            "finbridge_acc62_recon",
        ],
    )?;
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
            "doc_primary_cash",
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
            let mut expected = triggers(&fresh)?;
            // The new temporal guard also rejects a self-referencing successor.
            for sql in &mut expected {
                if sql
                    .starts_with("CREATE TRIGGER trg_sqlite_hr_position_occupancy_supersede_only ")
                {
                    *sql = sql
                        .replace("_supersede_only ", "_supersede_only_v2 ")
                        .replace(
                            "OR NEW.superseded_at IS NULL",
                            "OR NEW.superseded_by_id = OLD.id OR NEW.superseded_at IS NULL",
                        );
                }
            }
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
