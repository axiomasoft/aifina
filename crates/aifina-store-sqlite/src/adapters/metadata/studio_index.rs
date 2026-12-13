//! Durable queue shared by both index workers.
use aifina_core::{ProblemDetails, jcs_sha256_hex};
use rusqlite::{Connection, OptionalExtension};

/// Pick a single scoped index request.
pub const NEXT: &str = "SELECT entity_key,field_key FROM studio_index_job WHERE org_id=$1 AND is_sandbox=$2 AND build_state='QUEUED_CONCURRENTLY' ORDER BY entity_key,field_key LIMIT 1";
/// Advance only the selected scoped job after the index exists.
pub const READY: &str = "UPDATE studio_index_job SET build_state='ACTIVE_READY' WHERE org_id=$1 AND is_sandbox=$2 AND entity_key=$3 AND field_key=$4 AND build_state='QUEUED_CONCURRENTLY'";

/// Only signed ASCII identifiers can enter expression index DDL; the physical name is a digest.
pub fn statement(entity: &str, field: &str, pg: bool) -> Result<(String, String), ProblemDetails> {
    let valid = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    if !entity.split('.').all(valid) || !valid(field) {
        return Err(super::invalid("invalid index identifier"));
    }
    let digest = jcs_sha256_hex(&(entity, field)).map_err(super::invalid)?;
    let name = format!("cst_expr_{}", &digest[..32]);
    let (modifier, table, expr) = if pg {
        (
            " CONCURRENTLY",
            "public.cst_record",
            format!("(data_json ->> '{field}')"),
        )
    } else {
        (
            "",
            "cst_record",
            format!("json_extract(data_json,'$.{field}')"),
        )
    };
    Ok((
        name.clone(),
        format!(
            "CREATE INDEX{modifier} IF NOT EXISTS {name} ON {table}(org_id,is_sandbox,entity_key,{expr}) WHERE entity_key='{entity}'"
        ),
    ))
}

/// Build at most one index per scope in the worker's own immediate transaction.
pub fn build(conn: &Connection, org: &str) -> Result<(), ProblemDetails> {
    if conn.is_autocommit() {
        return Err(super::invalid(
            "index worker requires immediate transaction",
        ));
    }
    for sandbox in [false, true] {
        let job = conn
            .query_row(&NEXT.replace('$', "?"), (org, sandbox), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()
            .map_err(super::db)?;
        if let Some((entity, field)) = job {
            let (name, sql) = statement(&entity, &field, false)?;
            conn.execute_batch(&sql).map_err(super::db)?;
            // IF NOT EXISTS also succeeds for an unrelated index with the same name.
            let definition: String = conn.query_row(
                "SELECT sql FROM main.sqlite_schema WHERE type='index' AND tbl_name='cst_record' AND name=?1",
                [name], |r| r.get(0),
            ).map_err(super::db)?;
            if definition != sql.replacen(" IF NOT EXISTS", "", 1) {
                return Err(super::invalid(
                    "unexpected Studio expression index definition",
                ));
            }
            conn.execute(&READY.replace('$', "?"), (org, sandbox, entity, field))
                .map_err(super::db)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn studio_publish_expression_indexes_bind_only_declared_field() {
        let (name, sqlite) =
            super::statement("acme.fleet.vehicle", "plate_no", false).expect("sqlite");
        let (pg_name, pg) =
            super::statement("acme.fleet.vehicle", "plate_no", true).expect("postgres");
        assert_eq!(name, pg_name);
        assert!(sqlite.contains("json_extract(data_json,'$.plate_no')"));
        assert!(pg.contains("INDEX CONCURRENTLY") && pg.contains("org_id,is_sandbox,entity_key"));
        assert!(super::statement("acme.vehicle", "bad-field", false).is_err());
    }
}
