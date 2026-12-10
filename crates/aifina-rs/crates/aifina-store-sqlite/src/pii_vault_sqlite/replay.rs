use super::*;
use aifina_org::pii_vault::vault_orchestrator::revoke_subject_keys;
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
        let keys = match query_subject_state(conn, &act.org_id, &act.subject_id) {
            Ok((_, keys, _, _)) => keys,
            Err(PiiVaultError::SubjectNotFound(_)) => continue,
            Err(err) => return Err(err),
        };
        report.verified_acts_scanned += 1;
        revoke_subject_keys(keyring, &keys, act.destroyed_slot)?;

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

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_org::pii_vault::{
        CANONICAL_DESTRUCTION_METHOD, DestructionReasonCode, ISPDN_IDENTIFIER,
        InMemoryExternalRetentionKeyring, reapply_post_cutoff_destruction_acts,
    };
    use aifina_org::{SQLITE_STRICT_HIERARCHY_DDL, SQLITE_STRICT_PII_VAULT_DDL};
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    #[tokio::test]
    async fn destruction_replay_skips_absent_subjects_and_propagates_read_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        let org = "org_01J00000000000000000000001";
        let subject = "pii_01J00000000000000000000002";
        let store = mutations::open_in_memory_bootstrapped(
            SQLITE_STRICT_HIERARCHY_DDL,
            SQLITE_STRICT_PII_VAULT_DDL,
        )?;
        let keyring = InMemoryExternalRetentionKeyring::new();
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let verifying_key = signing_key.verifying_key();
        let act = DestructionActRecord {
            id: "pii_01J00000000000000000000003".into(),
            org_id: org.into(),
            operation_id: "op-3".into(),
            act_number: "ACT-3".into(),
            subject_id: subject.into(),
            destroyed_slot: DestructionSlot::AllSubjectKeys,
            destroyed_key_sha256: "ab".repeat(32),
            destruction_reason_code: DestructionReasonCode::RetentionExpired,
            ispdn_identifier: ISPDN_IDENTIFIER.into(),
            destruction_method: CANONICAL_DESTRUCTION_METHOD.into(),
            executed_by_actor_id: "usr_01J00000000000000000000001".into(),
            ukep_signature_id: None,
            vaulter_pdfa_node_ref: None,
            journal_extract_node_ref: None,
            pdfa_sha256_hex: None,
            signature_sha256_hex: None,
            journal_audit_record_id: "aud_01J00000000000000000000003".into(),
            retain_act_until: "2030-01-01".into(),
            created_at: 1,
        };
        let history = SignedWormActHistory::build_signed(1, &[(act, "{}".into())], &signing_key)?;
        let live = || {
            reapply_post_cutoff_destruction_acts(
                &store,
                &keyring,
                org,
                1,
                Some(&history),
                &verifying_key,
            )
        };
        let staged = || {
            reapply_worm_history_on_sqlite_conn(
                &mut store.conn.lock().expect("SQLite connection"),
                &keyring,
                1,
                &history,
                &verifying_key,
            )
        };

        assert_eq!(live().await?.already_applied_count, 1);
        assert_eq!(staged()?.verified_acts_scanned, 0);
        mutations::ensure_org_seeded(&store, org)?;
        {
            let mut conn = store.conn.lock().expect("SQLite connection");
            conn.execute(
                "INSERT INTO pii_vault_subject
                 (id, org_id, subject_category, max_retention_basis, effective_retain_until, created_at)
                 VALUES (?1, ?2, 'CANDIDATE', 'CANDIDATE_30D', '2020-01-01', 1)",
                params![subject, org],
            )?;
            conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
                AuthAction::Read {
                    table_name: "pii_vault_subject",
                    column_name: "max_retention_basis",
                    ..
                } => Authorization::Deny,
                _ => Authorization::Allow,
            }))?;
        }
        for result in [live().await, staged()] {
            assert!(
                matches!(result, Err(PiiVaultError::Storage(ref msg)) if msg.contains("max_retention_basis"))
            );
        }
        let status: String = store.conn.lock().expect("SQLite connection").query_row(
            "SELECT vault_status FROM pii_vault_subject WHERE org_id = ?1 AND id = ?2",
            params![org, subject],
            |row| row.get(0),
        )?;
        assert_eq!(status, "ACTIVE");
        Ok(())
    }
}
