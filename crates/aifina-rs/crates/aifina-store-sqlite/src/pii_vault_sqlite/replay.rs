use super::*;
use rusqlite::Transaction;

pub(super) fn subject_exists(
    conn: &Connection,
    act: &DestructionActRecord,
) -> Result<bool, PiiVaultError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pii_vault_subject WHERE org_id = ?1 AND id = ?2)",
        params![act.org_id, act.subject_id],
        |r| r.get(0),
    )
    .map_err(map_sqlite_err)
}

/// Applies a verified act exactly once under the writer lock shared by online replay and restore.
pub(super) fn apply_act(
    tx: &Transaction<'_>,
    act: &DestructionActRecord,
    journal_payload_jcs: &str,
) -> Result<bool, PiiVaultError> {
    let exists_act: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM pii_vault_destruction_act
         WHERE org_id = ?1 AND subject_id = ?2 AND destroyed_slot = ?3",
            params![act.org_id, act.subject_id, act.destroyed_slot.as_sql()],
            |r| r.get(0),
        )
        .map_err(map_sqlite_err)?;
    if exists_act > 0 {
        return Ok(false);
    }
    if act.destroyed_slot == DestructionSlot::AllSubjectKeys {
        tx.execute(
            "UPDATE pii_vault_retention_hold
         SET released_at = ?3
         WHERE org_id = ?1 AND subject_id = ?2 AND released_at IS NULL",
            params![act.org_id, act.subject_id, act.created_at],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "UPDATE pii_vault_subject
         SET active_fz402_hold = 0, litigation_hold = 0
         WHERE org_id = ?1 AND id = ?2 AND vault_status <> 'CRYPTO_SHREDDED'",
            params![act.org_id, act.subject_id],
        )
        .map_err(map_sqlite_err)?;
    }
    let replay_attr = DestructionAuditAttribution::human(&act.executed_by_actor_id);
    apply_destruction_in_sqlite_tx(
        tx,
        act,
        act.created_at,
        journal_payload_jcs,
        &act.operation_id,
        &replay_attr,
    )?;
    Ok(true)
}

/// Synchronously verifies an independently surviving [`SignedWormActHistory`] and replays all
/// post-cutoff destruction acts directly against a staged SQLite `db.aifina` connection strictly
/// BEFORE atomic publication (`Blocker 6` pre-traffic anti-resurrection invariant).
pub fn reapply_worm_history_on_sqlite_conn(
    conn: &mut Connection,
    keyring: &dyn ExternalRetentionKeyringPort,
    required_cutoff_utc_ms: i64,
    worm_history: &SignedWormActHistory,
    verifying_key: &VerifyingKey,
) -> Result<ReplayReport, PiiVaultError> {
    worm_history.verify_through_cutoff(required_cutoff_utc_ms, verifying_key)?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA recursive_triggers = ON;")
        .map_err(map_sqlite_err)?;
    conn.execute_batch(SQLITE_PII_AUDIT_DDL)
        .map_err(map_sqlite_err)?;

    let mut report = ReplayReport {
        verified_acts_scanned: 0,
        reapplied_count: 0,
        already_applied_count: 0,
    };

    for entry in &worm_history.entries {
        let act = &entry.act;
        // Skip acts belonging to orgs/subjects not present in this SQLite database.
        if !subject_exists(conn, act)? {
            continue;
        }
        report.verified_acts_scanned += 1;

        if let Ok((_subj, keys, _ciphers, _holds)) =
            query_subject_state(conn, &act.org_id, &act.subject_id)
        {
            for k in &keys {
                let should_revoke = match act.destroyed_slot {
                    DestructionSlot::OptOperationalDek => k.key_slot == KeySlot::OptOperationalDek,
                    DestructionSlot::AllSubjectKeys => true,
                };
                if should_revoke {
                    let slot_ref = SubjectKeySlotRef::new(
                        &k.org_id,
                        &k.retention_bucket_id,
                        &k.subject_id,
                        k.key_slot.as_sql(),
                    );
                    keyring.revoke_subject_slot(&slot_ref)?;
                }
            }
        }

        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let applied = apply_act(&tx, act, &entry.journal_payload_jcs)?;
        tx.commit().map_err(map_sqlite_err)?;
        if applied {
            report.reapplied_count += 1;
        } else {
            report.already_applied_count += 1;
        }
    }

    Ok(report)
}
