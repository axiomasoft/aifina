//! Restore the general-ledger projection from the filing unit's preserved evidence.
use super::migration::backend;
use crate::standalone_db_opener::SqliteOpenError;
use rusqlite::{Connection, params};
pub(super) fn restore(conn: &Connection) -> Result<(), SqliteOpenError> {
    let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='tax_period_lock' AND type='table')",[], |r|r.get(0)).map_err(backend)?;
    if !exists {
        return Ok(());
    }
    let legacy:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('tax_period_lock') WHERE name='tax_regime')",[],|r|r.get(0)).map_err(backend)?;
    let source = if legacy {
        include_str!("../../../sql/universal_journal/queries/filed_periods.sql")
    } else {
        include_str!("../../../sql/universal_journal/queries/filing_units.sql")
    };
    let mut statement = conn.prepare(source).map_err(backend)?;
    let mut rows = statement.query([]).map_err(backend)?;
    while let Some(row) = rows.next().map_err(backend)? {
        let org: String = row.get(0).map_err(backend)?;
        let regime: String = row.get(1).map_err(backend)?;
        let period: String = row.get(2).map_err(backend)?;
        let epoch: i64 = row.get(3).map_err(backend)?;
        let filing: String = row.get(4).map_err(backend)?;
        let pack: String = row.get(5).map_err(backend)?;
        let rules: String = row.get(6).map_err(backend)?;
        let state: String = row.get(7).map_err(backend)?;
        for digest in [&pack, &rules] {
            if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(backend(format!(
                    "invalid filing evidence for {org}/{period}"
                )));
            }
        }
        let values = params![org, regime, period, epoch, filing, pack, rules, state];
        conn.execute(
            include_str!("../../../sql/universal_journal/queries/restore_filing.sql"),
            values,
        )
        .map_err(backend)?;
        let matches: bool = conn
            .query_row(
                include_str!("../../../sql/universal_journal/queries/verify_filing.sql"),
                values,
                |r| r.get(0),
            )
            .map_err(backend)?;
        if !matches {
            return Err(backend(format!(
                "conflicting filing evidence for {org}/{period}"
            )));
        }
    }
    Ok(())
}
