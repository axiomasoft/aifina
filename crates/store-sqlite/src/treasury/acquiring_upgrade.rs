//! Rebuild children before their parent inside the caller's immediate transaction.
use rusqlite::{Connection, Result};

pub(crate) fn upgrade_acquiring(conn: &Connection) -> Result<()> {
    let legacy:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('bnk_acquiring_batch') WHERE name='id') AND NOT EXISTS(SELECT 1 FROM pragma_table_info('bnk_acquiring_batch') WHERE name='channel_kind')",[],|r|r.get(0))?;
    if !legacy {
        return Ok(());
    }
    let mut stmt=conn.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name IN ('bnk_acquiring_batch','bnk_acquiring_receipt','bnk_acquiring_slip') AND type IN ('index','trigger') AND sql IS NOT NULL AND name NOT IN ('bnk_acquiring_settlement_uq','bnk_acquiring_batch_slip_uq','bnk_acquiring_receipt_ref_uq') ORDER BY type,name")?;
    let objects = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    drop(stmt);
    let mut restore = Vec::new();
    for table in [
        "bnk_acquiring_slip",
        "bnk_acquiring_receipt",
        "bnk_acquiring_batch",
    ] {
        let columns: Option<String> = conn.query_row(
            "SELECT group_concat(printf('\"%w\"',name),',') FROM pragma_table_info(?1)",
            [table],
            |r| r.get(0),
        )?;
        if let Some(cols) = columns {
            conn.execute_batch(&format!(
                "CREATE TABLE {table}_upgrade AS SELECT {cols} FROM {table}; DROP TABLE {table};"
            ))?;
            restore.push(format!("INSERT INTO {table}({cols}) SELECT {cols} FROM {table}_upgrade; DROP TABLE {table}_upgrade;"));
        }
    }
    conn.execute_batch(super::MIGRATION)?;
    for sql in restore.into_iter().rev().chain(objects) {
        conn.execute_batch(&sql)?;
    }
    Ok(())
}
