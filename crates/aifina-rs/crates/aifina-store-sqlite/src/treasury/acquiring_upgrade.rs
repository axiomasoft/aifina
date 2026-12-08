//! SQLite requires a table rebuild to replace a table-level payout CHECK.
use rusqlite::{Connection, Result};

pub(crate) fn upgrade_acquiring(conn: &Connection) -> Result<()> {
    let legacy:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('bnk_acquiring_batch') WHERE name='id') AND NOT EXISTS(SELECT 1 FROM pragma_table_info('bnk_acquiring_batch') WHERE name='refunds_minor')",[],|r|r.get(0))?;
    if !legacy {
        return Ok(());
    }
    let mut stmt=conn.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name IN ('bnk_acquiring_batch','bnk_acquiring_slip') AND type IN ('index','trigger') AND sql IS NOT NULL AND name NOT IN ('bnk_acquiring_settlement_uq','bnk_acquiring_batch_slip_uq') ORDER BY type,name")?;
    let objects = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    drop(stmt);
    conn.execute_batch(
        "CREATE TABLE acquiring_batches_upgrade AS SELECT * FROM bnk_acquiring_batch;
        CREATE TABLE acquiring_slips_upgrade AS SELECT * FROM bnk_acquiring_slip;
        DROP TABLE bnk_acquiring_slip; DROP TABLE bnk_acquiring_batch;",
    )?;
    conn.execute_batch(super::MIGRATION)?;
    conn.execute_batch("INSERT INTO bnk_acquiring_batch(id,org_id,account_id,settlement_date,settlement_tx_id,journal_entry_id,status,currency_code,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor) SELECT * FROM acquiring_batches_upgrade;
        INSERT INTO bnk_acquiring_slip SELECT * FROM acquiring_slips_upgrade;
        DROP TABLE acquiring_slips_upgrade; DROP TABLE acquiring_batches_upgrade;")?;
    for object in objects {
        conn.execute_batch(&object)?;
    }
    Ok(())
}
