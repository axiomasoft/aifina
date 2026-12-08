use super::*;

pub(super) fn verify_sqlite_fencing(
    tmp: &TempDirGuard,
    ten: &str,
    org_alpha: &str,
) -> Result<(), String> {
    // B2 regression: SQLite fenced write-admission MUST block INSERT, UPDATE, and DELETE on `doc_line`
    // and `party_party`, AND CDC capture MUST record INSERT/UPDATE/DELETE on `doc_line` & `party_party`.
    let b2_sqlite = tmp.path.join("b2_triggers.sqlite");
    bootstrap_sqlite_p23(&b2_sqlite, ten, org_alpha, 1, "ACTIVE", false)?;
    let conn = rusqlite::Connection::open(&b2_sqlite).map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE sys_org_local_epoch SET cdc_capture_on = 1 WHERE org_id = ?1",
        rusqlite::params![org_alpha],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
            "INSERT INTO doc_header
             (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01J00000000000000000000511', ?1, 1000, 'INVOICE', 0, 20260601, '2026-06-01', 'DRAFT', 'USD', 1000, 0, 'API', '{}')",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
    conn.execute(
            "INSERT INTO doc_line
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext)
             VALUES ('dln_01J00000000000000000000511', ?1, 1000, 'doc_01J00000000000000000000511', 1, 100000000000, 1000, 1000, 0, '{}')",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
    conn.execute(
            "UPDATE doc_line SET amount_minor = 2000 WHERE org_id = ?1 AND id = 'dln_01J00000000000000000000511'",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM doc_line WHERE org_id = ?1 AND id = 'dln_01J00000000000000000000511'",
        rusqlite::params![org_alpha],
    )
    .map_err(|e| e.to_string())?;
    let cdc_dln_ops: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sys_migration_cdc_log WHERE org_id = ?1 AND table_name = 'doc_line'",
                rusqlite::params![org_alpha],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
    assert_eq!(
        cdc_dln_ops, 3,
        "SQLite doc_line INSERT+UPDATE+DELETE MUST emit 3 CDC log rows"
    );
    // Re-insert doc_line while unfenced, then FENCE and verify INSERT, UPDATE, and DELETE ALL fail!
    conn.execute(
            "INSERT INTO doc_line
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext)
             VALUES ('dln_01J00000000000000000000512', ?1, 1000, 'doc_01J00000000000000000000511', 2, 100000000000, 1000, 1000, 0, '{}')",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE sys_org_local_epoch SET write_fenced = 1 WHERE org_id = ?1",
        rusqlite::params![org_alpha],
    )
    .map_err(|e| e.to_string())?;
    assert!(
            conn.execute(
                "INSERT INTO doc_line
                 (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext)
                 VALUES ('dln_01J00000000000000000000513', ?1, 1000, 'doc_01J00000000000000000000511', 3, 100000000000, 1000, 1000, 0, '{}')",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "fenced SQLite MUST reject doc_line INSERT"
        );
    assert!(
            conn.execute(
                "UPDATE doc_line SET amount_minor = 9999 WHERE org_id = ?1 AND id = 'dln_01J00000000000000000000512'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "fenced SQLite MUST reject doc_line UPDATE"
        );
    assert!(
        conn.execute(
            "DELETE FROM doc_line WHERE org_id = ?1 AND id = 'dln_01J00000000000000000000512'",
            rusqlite::params![org_alpha],
        )
        .is_err(),
        "fenced SQLite MUST reject doc_line DELETE"
    );
    // B2 Round-3 regression: fenced SQLite MUST reject DELETE and non-reconciliation UPDATE on
    // `sys_external_effect_intent` (both when `write_fenced=1` AND when `effect_admission_open=0`),
    // and reject portable `core_organization` mutations while fenced!
    conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 0, effect_admission_open = 1 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
    conn.execute(
            "INSERT INTO sys_external_effect_intent
             (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
             VALUES (?1, 'cmd_01J00000000000000000000591', 'idem_b2_sent_591', 1, 1, 1, 'BANK', '{\"amt\":\"100\"}', 'SENT', 1000),
                    (?1, 'cmd_01J00000000000000000000592', 'idem_b2_disp_592', 2, 1, 1, 'BANK', '{\"amt\":\"200\"}', 'DISPATCHING', 1000)",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;

    // Fence both write_fenced=1 and effect_admission_open=0 -> DELETE SENT intent MUST fail!
    conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 0 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
    assert!(
            conn.execute(
                "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000591'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B2: fenced SQLite (write_fenced=1, effect_admission_open=0) MUST reject SENT intent DELETE"
        );
    assert!(
            conn.execute(
                "UPDATE sys_external_effect_intent SET payload_jcs = '{\"tampered\":true}' WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000591'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B2: fenced SQLite MUST reject tampering UPDATE on SENT intent"
        );
    assert!(
        conn.execute(
            "UPDATE core_organization SET settings = '{\"tampered\":true}' WHERE id = ?1",
            rusqlite::params![org_alpha],
        )
        .is_err(),
        "B1: fenced SQLite MUST reject core_organization.settings UPDATE"
    );

    // With write_fenced=0, effect_admission_open=0 -> DELETE MUST still fail, while reconciling DISPATCHING succeeds!
    conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 0, effect_admission_open = 0 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
    assert!(
            conn.execute(
                "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000591'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B2: SQLite with effect_admission_open=0 MUST reject intent DELETE"
        );
    conn.execute(
            "UPDATE sys_external_effect_intent SET state = 'SENT_EXTERNAL_RECONCILED' WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000592'",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| format!("reconciling DISPATCHING intent before write fence must remain allowed: {e}"))?;

    // With write_fenced=1, effect_admission_open=1 -> DELETE MUST fail!
    conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 1 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
    assert!(
            conn.execute(
                "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000591'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B2: SQLite with write_fenced=1 MUST reject intent DELETE"
        );
    Ok(())
}
