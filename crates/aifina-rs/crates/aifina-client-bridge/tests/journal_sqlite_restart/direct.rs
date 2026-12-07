//! Exercise seal constraints through the same SQL used by the store on a real connection.
use aifina_testkit::journal_probe::{Probe, omitted_tax_line, snapshot};
use serde_json::Value;
macro_rules! query {
    ($name:literal) => {
        include_str!(concat!(
            "../../../aifina-store-sqlite/sql/universal_journal/queries/",
            $name,
            ".sql"
        ))
    };
}
use aifina_store_sqlite::rusqlite::{Connection, params};
pub(super) fn exercise(
    conn: &Connection,
    original: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let org = "org_01J00000000000000000000001";
    for case in [
        Probe::MissingSeal,
        Probe::ForeignSeal,
        Probe::MisdirectedPair,
        Probe::ShiftedAllocation,
        Probe::WrongSign,
        Probe::WrongBook,
    ] {
        let (id, raw) = snapshot(original, case)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> aifina_store_sqlite::rusqlite::Result<()> {
            stage(conn, org, &id, &raw, case)?;
            conn.execute_batch("COMMIT")
        })();
        let message = result
            .err()
            .ok_or("bad posting must fail at seal or commit")?
            .to_string();
        conn.execute_batch("ROLLBACK")?;
        assert!(case.diagnostic(&message), "{case:?}: {message}");
    }
    let batches = omitted_tax_line(original, "acv_01J00000000000000000000002")?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let group: Value = serde_json::from_str(&batches[0])?;
    stage(
        conn,
        org,
        group["id"].as_str().ok_or("group id")?,
        &batches[0],
        Probe::Balanced,
    )?;
    let group: Value = serde_json::from_str(&batches[1])?;
    let error = stage(
        conn,
        org,
        group["id"].as_str().ok_or("group id")?,
        &batches[1],
        Probe::Balanced,
    )
    .err()
    .ok_or("full must reverse tax-only leg")?;
    assert!(
        error.to_string().contains("ERR_FULL_STORNO_INCOMPLETE"),
        "{error}"
    );
    conn.execute_batch("ROLLBACK")?;
    Ok(())
}

fn stage(
    conn: &Connection,
    org: &str,
    id: &str,
    raw: &str,
    case: Probe,
) -> aifina_store_sqlite::rusqlite::Result<()> {
    let seq: i64 = conn.query_row(query!("next_sequence"), [org], |r| r.get(0))?;
    conn.execute(
        query!("insert_group"),
        params![org, "*", raw, 4_000_000_000_000_i64, seq, true],
    )?;
    let mut header = query!("insert_entries").to_owned();
    if case == Probe::ForeignSeal {
        header = header.replace(
            "created_at,identity ->> 'id',source_document_id",
            "created_at,id,source_document_id",
        );
    }
    conn.execute(
        &header,
        params![
            org,
            id,
            "operator",
            "request",
            id,
            "",
            if raw.contains("TIMING_ACCRUAL_DIFF") {
                r#"["RSBU","MGMT"]"#
            } else if case == Probe::WrongBook {
                r#"["MGMT_ELIM"]"#
            } else {
                r#"["MGMT"]"#
            }
        ],
    )?;
    for sql in [
        query!("insert_lines"),
        query!("insert_pairs"),
        query!("seal_entries"),
    ] {
        if sql == query!("seal_entries") && case == Probe::MissingSeal {
            continue;
        }
        conn.execute(sql, params![org, id])?;
    }
    Ok(())
}
