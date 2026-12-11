use super::*;

pub(super) fn sqlite_table_exists(conn: &Connection, table: &str) -> Result<bool, ProblemDetails> {
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type IN ('table', 'view') AND name=?1",
            params![table],
            |r| r.get(0),
        )
        .map_err(sqlite_err)?;
    Ok(count > 0)
}

fn str_id(payload: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        payload
            .get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}

fn ym_prefix(raw: &str) -> Option<String> {
    // `get` instead of slicing: a multi-byte character inside the first seven bytes must
    // yield None, not panic the request.
    let prefix = raw.trim().get(..7)?;
    parse_period_ym(prefix).is_ok().then(|| prefix.to_owned())
}

pub(super) fn resolve_authoritative_period_and_close_run_sqlite(
    conn: &Connection,
    org_id: &str,
    payload: &Value,
) -> Result<(Option<String>, bool), ProblemDetails> {
    let close_run_id = str_id(payload, &["closeRunId"]);
    let resolved = if let Some(eid) = str_id(
        payload,
        &[
            "entryId",
            "reversedEntryId",
            "journalEntryId",
            "originalEntryId",
        ],
    ) {
        if sqlite_table_exists(conn, "fin_journal_entry")? {
            conn.query_row(
                "SELECT posting_period, occurred_on FROM fin_journal_entry WHERE org_id = ?1 AND id = ?2",
                params![org_id, eid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(sqlite_err)?
            .and_then(|(pp, occ)| ym_prefix(&pp).or_else(|| ym_prefix(&occ)))
        } else {
            None
        }
    } else if let Some(ref crid) = close_run_id {
        conn.query_row(
            "SELECT period_ym FROM lic_close_run_admission WHERE org_id = ?1 AND close_run_id = ?2",
            params![org_id, crid],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(sqlite_err)?
        .and_then(|s| ym_prefix(&s))
    } else if let Some(did) = str_id(payload, &["originalDocumentId", "documentId", "docId"]) {
        if sqlite_table_exists(conn, "doc_header")? {
            conn.query_row(
                "SELECT economic_date FROM doc_header WHERE org_id = ?1 AND id = ?2",
                params![org_id, did],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(sqlite_err)?
            .and_then(|s| ym_prefix(&s))
        } else if sqlite_table_exists(conn, "doc_document")? {
            conn.query_row(
                "SELECT economic_date FROM doc_document WHERE org_id = ?1 AND id = ?2",
                params![org_id, did],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(sqlite_err)?
            .and_then(|s| ym_prefix(&s))
        } else {
            None
        }
    } else if let Some(pcid) = str_id(payload, &["periodCloseId"]) {
        if sqlite_table_exists(conn, "fin_period_close")? {
            conn.query_row(
                "SELECT period_end FROM fin_period_close WHERE org_id = ?1 AND id = ?2",
                params![org_id, pcid],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(sqlite_err)?
            .and_then(|s| ym_prefix(&s))
        } else {
            None
        }
    } else if let Some(pid) = str_id(payload, &["periodLockId", "periodId"]) {
        let mut found = None;
        if sqlite_table_exists(conn, "fin_period_lock")? {
            found = conn
                .query_row(
                    "SELECT period_id FROM fin_period_lock WHERE org_id = ?1 AND period_id = ?2 LIMIT 1",
                    params![org_id, pid],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_err)?
                .and_then(|s| ym_prefix(&s));
        }
        if found.is_none() {
            found = conn
                .query_row(
                    "SELECT period_ym FROM lic_close_run_admission WHERE org_id = ?1 AND (period_ym = ?2 OR close_run_id = ?2) LIMIT 1",
                    params![org_id, pid],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_err)?
                .and_then(|s| ym_prefix(&s));
        }
        found
    } else {
        None
    };

    let has_open = if let Some(ref crid) = close_run_id {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM lic_close_run_admission WHERE org_id = ?1 AND close_run_id = ?2 AND status = 'OPEN')",
            params![org_id, crid],
            |r| r.get(0),
        )
        .map_err(sqlite_err)?
    } else if let Some(ref ym) = resolved {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM lic_close_run_admission WHERE org_id = ?1 AND period_ym = ?2 AND status = 'OPEN')",
            params![org_id, ym],
            |r| r.get(0),
        )
        .map_err(sqlite_err)?
    } else {
        false
    };

    Ok((resolved, has_open))
}

#[cfg(test)]
mod period_prefix_tests {
    use super::ym_prefix;

    #[test]
    fn non_ascii_within_prefix_is_rejected_without_panicking() {
        assert_eq!(ym_prefix("2026-03-15").as_deref(), Some("2026-03"));
        assert_eq!(ym_prefix("2026-0й-01"), None);
        assert_eq!(ym_prefix("202"), None);
    }
}
