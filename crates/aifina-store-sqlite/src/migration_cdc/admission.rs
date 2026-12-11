use super::*;

/// Seeds `sys_org_local_epoch` and `sys_runtime_lineage` idempotently for `org_id`.
pub fn seed_sqlite_org_authority_and_epoch(
    conn: &Connection,
    org_id: &str,
    active_epoch: i64,
    origin_lineage_id: &str,
    active_lineage_id: &str,
    writer_epoch: i64,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, fenced_reason, updated_at)
         VALUES (?1, ?2, 0, 0, NULL, ?3)
         ON CONFLICT (org_id) DO UPDATE SET active_epoch = excluded.active_epoch, updated_at = excluded.updated_at",
        params![org_id, active_epoch, now_ms],
    )
    .map_err(|e| format!("seed sys_org_local_epoch failed: {e}"))?;

    conn.execute(
        "INSERT INTO sys_runtime_lineage (
             org_id, origin_lineage_id, lineage_id, db_writer_epoch,
             last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at
         ) VALUES (?1, ?2, ?3, ?4, 0, '0', 0, 'CLEAN', ?5)
         ON CONFLICT (org_id) DO NOTHING",
        params![org_id, origin_lineage_id, active_lineage_id, writer_epoch, now_ms],
    )
    .map_err(|e| format!("seed sys_runtime_lineage failed: {e}"))?;
    Ok(())
}

/// Drains concurrent SQLite writers via `BEGIN IMMEDIATE` and atomically enables `cdc_capture_on = 1`.
pub fn enable_sqlite_cdc_capture_drained(
    conn: &Connection,
    org_id: &str,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("BEGIN IMMEDIATE cdc enable failed: {e}"))?;
    let res = conn.execute(
        "UPDATE sys_org_local_epoch SET cdc_capture_on = 1, updated_at = ?2 WHERE org_id = ?1",
        params![org_id, now_ms],
    );
    match res {
        Ok(0) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(format!("missing sys_org_local_epoch for `{org_id}`"))
        }
        Ok(_) => conn
            .execute_batch("COMMIT;")
            .map_err(|e| format!("COMMIT cdc enable failed: {e}")),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(format!("update cdc_capture_on failed: {e}"))
        }
    }
}

/// Atomically opens or revokes external effect admission (`effect_admission_open`) in SQLite.
pub fn set_sqlite_effect_admission(
    conn: &Connection,
    org_id: &str,
    open: bool,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("BEGIN IMMEDIATE effect admission failed: {e}"))?;
    let res = conn.execute(
        "UPDATE sys_org_local_epoch SET effect_admission_open = ?2, updated_at = ?3 WHERE org_id = ?1",
        params![org_id, i64::from(open), now_ms],
    );
    match res {
        Ok(0) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(format!("missing sys_org_local_epoch for `{org_id}`"))
        }
        Ok(_) => conn
            .execute_batch("COMMIT;")
            .map_err(|e| format!("COMMIT effect admission failed: {e}")),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(format!("update effect_admission_open failed: {e}"))
        }
    }
}

/// Commits the source write fence in a single `BEGIN IMMEDIATE` transaction so no active writers remain.
pub fn set_sqlite_write_fence(
    conn: &Connection,
    org_id: &str,
    write_fenced: bool,
    org_fence_state: &str,
    reason: Option<&str>,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("BEGIN IMMEDIATE fence failed: {e}"))?;
    let res = (|| -> Result<(), String> {
        let r1 = conn
            .execute(
                "UPDATE core_organization SET write_fence_state = ?2 WHERE id = ?1",
                params![org_id, org_fence_state],
            )
            .map_err(|e| e.to_string())?;
        let r2 = conn
            .execute(
                "UPDATE sys_org_local_epoch
                 SET write_fenced = ?2,
                     effect_admission_open = CASE
                         WHEN ?2 = 1 THEN 0
                         WHEN ?5 = 'ACTIVE' THEN 1
                         ELSE effect_admission_open
                     END,
                     fenced_reason = ?3,
                     updated_at = ?4
                 WHERE org_id = ?1",
                params![
                    org_id,
                    i64::from(write_fenced),
                    reason,
                    now_ms,
                    org_fence_state
                ],
            )
            .map_err(|e| e.to_string())?;
        if r1 == 0 || r2 == 0 {
            return Err(format!("missing org/epoch rows for `{org_id}`"));
        }
        Ok(())
    })();
    match res {
        Ok(()) => conn
            .execute_batch("COMMIT;")
            .map_err(|e| format!("COMMIT fence failed: {e}")),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

/// Promotes `placement_epoch` and `active_epoch` on SQLite and opens writes (`ACTIVE`).
pub fn promote_sqlite_local_epoch(
    conn: &Connection,
    org_id: &str,
    new_epoch: i64,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("BEGIN IMMEDIATE promote failed: {e}"))?;
    let res = (|| -> Result<(), String> {
        conn.execute(
            "UPDATE core_organization SET placement_epoch = ?2, write_fence_state = 'ACTIVE' WHERE id = ?1",
            params![org_id, new_epoch],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE sys_org_local_epoch
             SET active_epoch = ?2,
                 write_fenced = 0,
                 effect_admission_open = 1,
                 fenced_reason = NULL,
                 updated_at = ?3
             WHERE org_id = ?1",
            params![org_id, new_epoch, now_ms],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })();
    match res {
        Ok(()) => conn
            .execute_batch("COMMIT;")
            .map_err(|e| format!("COMMIT promote failed: {e}")),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}
