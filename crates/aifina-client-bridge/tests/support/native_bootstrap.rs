//! Preserve native host identity when installing a frozen data-plane archive.
use aifina_store_sqlite::rusqlite::{self, Connection, params_from_iter, types::Value};

pub(super) fn copy(src: &Connection, dst: &Connection) -> rusqlite::Result<()> {
    for name in [
        "_aifina_authority_state",
        "sys_doc_sequence",
        "local_cmd_receipt",
    ] {
        let ddl: String = src.query_row(
            "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
            [name],
            |r| r.get(0),
        )?;
        dst.execute_batch(&ddl)?;
        let mut rows = src.prepare(&format!("SELECT * FROM {name}"))?;
        let n = rows.column_count();
        let placeholders = vec!["?"; n].join(", ");
        let mut insert = dst.prepare(&format!("INSERT INTO {name} VALUES ({placeholders})"))?;
        let mut rows = rows.query([])?;
        while let Some(row) = rows.next()? {
            let values = (0..n)
                .map(|i| row.get::<_, Value>(i))
                .collect::<Result<Vec<_>, _>>()?;
            insert.execute(params_from_iter(values))?;
        }
    }
    Ok(())
}
