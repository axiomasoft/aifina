use super::*;
use rusqlite::Transaction;

pub(super) fn register(
    tx: &Transaction<'_>,
    hold: &RetentionHoldRecord,
) -> Result<SubjectRecord, PiiVaultError> {
    let (subj_before, _, _, _) = query_subject_state(tx, &hold.org_id, &hold.subject_id)?;
    if subj_before.vault_status == VaultStatus::CryptoShredded
        || subj_before.pending_destruction_slot == Some(DestructionSlot::AllSubjectKeys)
    {
        return Err(PiiVaultError::AlreadyShredded(format!(
            "cannot register retention hold on subject {} during or after full destruction",
            hold.subject_id
        )));
    }
    tx.execute(
        "INSERT INTO pii_vault_retention_hold
     (id, org_id, subject_id, hold_basis, hold_ref_id, retain_years_after_release,
      opened_at, released_at, released_by_actor_id)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            hold.id,
            hold.org_id,
            hold.subject_id,
            hold.hold_basis.as_sql(),
            hold.hold_ref_id,
            i64::from(hold.retain_years_after_release),
            hold.opened_at,
            hold.released_at,
            hold.released_by_actor_id
        ],
    )
    .map_err(map_sqlite_err)?;
    if hold.released_at.is_none() {
        let col = if hold.hold_basis == HoldBasis::LitigationHold {
            "litigation_hold"
        } else {
            "active_fz402_hold"
        };
        tx.execute(
            &format!("UPDATE pii_vault_subject SET {col} = 1 WHERE org_id = ?1 AND id = ?2"),
            params![hold.org_id, hold.subject_id],
        )
        .map_err(map_sqlite_err)?;
    }
    let (subj, _, _, _) = query_subject_state(tx, &hold.org_id, &hold.subject_id)?;
    Ok(subj)
}

pub(super) fn release(
    tx: &Transaction<'_>,
    org_id: &str,
    subject_id: &str,
    hold_id: &str,
    released_by_actor_id: &str,
    release_year: i16,
    released_at_ms: i64,
) -> Result<SubjectRecord, PiiVaultError> {
    let (subj_before, _, _, _) = query_subject_state(tx, org_id, subject_id)?;
    let retain_years_i64: Option<i64> = tx
        .query_row(
            "SELECT retain_years_after_release FROM pii_vault_retention_hold
         WHERE org_id = ?1 AND subject_id = ?2 AND id = ?3 AND released_at IS NULL",
            params![org_id, subject_id, hold_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some(retain_years_i64) = retain_years_i64 else {
        return Err(PiiVaultError::Storage(format!(
            "open retention hold '{hold_id}' not found for subject '{subject_id}'"
        )));
    };
    let retain_years = u16::try_from(retain_years_i64).map_err(|_| {
        PiiVaultError::InvalidIdentifier(
            "stored retain_years_after_release out of range".to_owned(),
        )
    })?;
    let computed = compute_release_retain_until(release_year, retain_years)?;
    let extended =
        extend_retention_deadline(subj_before.effective_retain_until.as_deref(), &computed)?;

    tx.execute(
        "UPDATE pii_vault_retention_hold
     SET released_at = ?4, released_by_actor_id = ?5
     WHERE org_id = ?1 AND subject_id = ?2 AND id = ?3 AND released_at IS NULL",
        params![
            org_id,
            subject_id,
            hold_id,
            released_at_ms,
            released_by_actor_id
        ],
    )
    .map_err(map_sqlite_err)?;
    let open_fz: i64 = tx
    .query_row(
        "SELECT COUNT(*) FROM pii_vault_retention_hold
         WHERE org_id = ?1 AND subject_id = ?2 AND released_at IS NULL AND hold_basis <> 'LITIGATION_HOLD'",
        params![org_id, subject_id],
        |r| r.get(0),
    )
    .map_err(map_sqlite_err)?;
    let open_lit: i64 = tx
    .query_row(
        "SELECT COUNT(*) FROM pii_vault_retention_hold
         WHERE org_id = ?1 AND subject_id = ?2 AND released_at IS NULL AND hold_basis = 'LITIGATION_HOLD'",
        params![org_id, subject_id],
        |r| r.get(0),
    )
    .map_err(map_sqlite_err)?;
    tx.execute(
        "UPDATE pii_vault_subject
     SET effective_retain_until = CASE
         WHEN effective_retain_until IS NULL OR effective_retain_until < ?3 THEN ?3
         ELSE effective_retain_until END,
         active_fz402_hold = ?4,
         litigation_hold = ?5
     WHERE org_id = ?1 AND id = ?2",
        params![
            org_id,
            subject_id,
            extended,
            i64::from(open_fz > 0),
            i64::from(open_lit > 0)
        ],
    )
    .map_err(map_sqlite_err)?;
    let (subj, _, _, _) = query_subject_state(tx, org_id, subject_id)?;
    Ok(subj)
}
