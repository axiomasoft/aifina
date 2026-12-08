//! Real SQLite 3.54+ `STRICT` implementation of [`aifina_org::pii_vault::PiiVaultStore`].
//!
//! Uses `BEGIN IMMEDIATE` transactions to serialize all per-subject hold registrations,
//! hold releases, manual shredding, and scheduler expiry decisions on SQLite.

/// SQLite `STRICT` PII Vault write & bootstrap helpers.
pub mod mutations;
mod queries;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use aifina_core::PrefixedUlid;
use aifina_org::pii_vault::store_port::{FencedDestructionState, LoadedSubjectState};
use aifina_org::pii_vault::{
    BlindIndexFieldKind, BlindIndexRecord, DestructionActRecord, DestructionAuditAttribution,
    DestructionSlot, HoldBasis, KeySlot, PiiVaultError, PiiVaultReadAuditEntry, PiiVaultStore,
    ReplayReport, RetentionHoldRecord, SignedWormActHistory, SubjectRecord, VaultCipherRecord,
    VaultKeyRecord, VaultStatus, check_full_shred_eligibility,
    check_sod10_litigation_release_vs_shred, compute_release_retain_until,
    extend_retention_deadline,
};
use aifina_ports::{BoxFuture, ExternalRetentionKeyringPort, SubjectKeySlotRef};
use ed25519_dalek::VerifyingKey;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use self::mutations::{apply_destruction_in_sqlite_tx, insert_bundle_in_tx};
pub use self::queries::SQLITE_PII_AUDIT_DDL;
use self::queries::{
    map_sqlite_err, query_committed_destruction_acts, query_destruction_act,
    query_subject_blind_indexes, query_subject_state,
};

/// Thread-safe SQLite 3.54+ `STRICT` adapter for [`PiiVaultStore`].
pub struct SqlitePiiVaultStore {
    conn: Mutex<Connection>,
    inject_audit_failure: AtomicBool,
}

impl SqlitePiiVaultStore {
    /// Wraps an opened SQLite `STRICT` connection (caller must have applied `SQLITE_STRICT_PII_VAULT_DDL`).
    pub fn new(conn: Connection) -> Result<Self, PiiVaultError> {
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA recursive_triggers = ON;")
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        conn.execute_batch(SQLITE_PII_AUDIT_DDL)
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        Ok(Self {
            conn: Mutex::new(conn),
            inject_audit_failure: AtomicBool::new(false),
        })
    }

    /// Toggles fault injection for `authz_read_audit` writes (proves fail-closed disclosure!).
    pub fn set_inject_audit_failure(&self, fail: bool) {
        self.inject_audit_failure.store(fail, Ordering::SeqCst);
    }

    /// Atomically inserts `party_party` and the full PII Vault subject bundle inside ONE SQLite
    /// `BEGIN IMMEDIATE` transaction (`Blocker 2` atomicity parity).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_person_party_and_subject_bundle(
        &self,
        org_id: &str,
        party_id: &str,
        party_kind: &str,
        party_name: &str,
        subject: &SubjectRecord,
        keys: &[VaultKeyRecord],
        ciphers: &[VaultCipherRecord],
        blind_indexes: &[BlindIndexRecord],
        created_at_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let mut g = self
            .conn
            .lock()
            .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
        let tx = g
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        tx.execute(
            "INSERT OR IGNORE INTO core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency)
             VALUES (?1, 1000, 'Standalone Org', 'RU', 'RUB')",
            params![org_id],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "INSERT INTO party_party
             (id, org_id, created_at, kind, name, name_sort_key, pii_subject_id)
             VALUES (?1, ?2, ?3, ?4, ?5, lower(?5), ?6)",
            params![
                party_id,
                org_id,
                created_at_ms,
                party_kind,
                party_name,
                Some(subject.id.as_str())
            ],
        )
        .map_err(map_sqlite_err)?;
        insert_bundle_in_tx(&tx, subject, keys, ciphers, blind_indexes)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Runs a read-only or inspection closure directly against the underlying SQLite connection.
    pub fn with_conn<T, F: FnOnce(&Connection) -> Result<T, PiiVaultError>>(
        &self,
        f: F,
    ) -> Result<T, PiiVaultError> {
        let g = self
            .conn
            .lock()
            .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
        f(&g)
    }
}

impl PiiVaultStore for SqlitePiiVaultStore {
    fn insert_subject_bundle<'a>(
        &'a self,
        subject: &'a SubjectRecord,
        keys: &'a [VaultKeyRecord],
        ciphers: &'a [VaultCipherRecord],
        blind_indexes: &'a [BlindIndexRecord],
    ) -> BoxFuture<'a, Result<(), PiiVaultError>> {
        Box::pin(async move {
            let mut g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let tx = g
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            insert_bundle_in_tx(&tx, subject, keys, ciphers, blind_indexes)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(())
        })
    }

    fn load_subject_state<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
    ) -> BoxFuture<'a, Result<LoadedSubjectState, PiiVaultError>> {
        Box::pin(async move {
            let g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            query_subject_state(&g, org_id, subject_id)
        })
    }

    fn load_destruction_act<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        slot: DestructionSlot,
    ) -> BoxFuture<'a, Result<Option<DestructionActRecord>, PiiVaultError>> {
        Box::pin(async move {
            let g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            query_destruction_act(&g, org_id, subject_id, slot)
        })
    }

    fn record_read_audit_durable<'a>(
        &'a self,
        entry: &'a PiiVaultReadAuditEntry,
    ) -> BoxFuture<'a, Result<(), PiiVaultError>> {
        Box::pin(async move {
            if self.inject_audit_failure.load(Ordering::SeqCst) {
                return Err(PiiVaultError::Storage(
                    "injected authz_read_audit durable write failure".to_owned(),
                ));
            }
            let mut g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let tx = g
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let audit_id = PrefixedUlid::generate("aud")
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?
                .to_string();
            let channel = entry.statutory_purpose.as_deref().map_or_else(
                || entry.ability_key.clone(),
                |p| format!("{}:{p}", entry.ability_key),
            );
            tx.execute(
                "INSERT INTO authz_read_audit
                 (id, org_id, created_at, version, user_id, actor_kind, initiator_user_id,
                  resource_type, resource_id, sensitivity, occurred_at, channel, row_count)
                 VALUES (?1, ?2, ?3, 1, ?4, 'human', ?4, 'pii_vault_subject', ?5, 'pii_subject', ?3, ?6, 1)",
                params![
                    audit_id,
                    entry.org_id,
                    entry.recorded_at_ms,
                    entry.actor_id,
                    entry.subject_id,
                    channel
                ],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(())
        })
    }

    fn register_retention_hold<'a>(
        &'a self,
        hold: &'a RetentionHoldRecord,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>> {
        Box::pin(async move {
            let mut g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let tx = g
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let (subj_before, _, _, _) = query_subject_state(&tx, &hold.org_id, &hold.subject_id)?;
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
                    &format!(
                        "UPDATE pii_vault_subject SET {col} = 1 WHERE org_id = ?1 AND id = ?2"
                    ),
                    params![hold.org_id, hold.subject_id],
                )
                .map_err(map_sqlite_err)?;
            }
            let (subj, _, _, _) = query_subject_state(&tx, &hold.org_id, &hold.subject_id)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(subj)
        })
    }

    fn release_retention_hold<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        hold_id: &'a str,
        released_by_actor_id: &'a str,
        release_year: i16,
        released_at_ms: i64,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>> {
        Box::pin(async move {
            let mut g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let tx = g
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let (subj_before, _, _, _) = query_subject_state(&tx, org_id, subject_id)?;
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
            let extended = extend_retention_deadline(
                subj_before.effective_retain_until.as_deref(),
                &computed,
            )?;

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
            let (subj, _, _, _) = query_subject_state(&tx, org_id, subject_id)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(subj)
        })
    }

    fn fence_destruction_operation<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        slot: DestructionSlot,
        shred_actor_id: &'a str,
        candidate_op_id: &'a str,
        initial_state_json: &'a str,
        today_utc_iso: &'a str,
    ) -> BoxFuture<'a, Result<FencedDestructionState, PiiVaultError>> {
        Box::pin(async move {
            let mut g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let tx = g
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let (subj, keys, _ciphers, holds) = query_subject_state(&tx, org_id, subject_id)?;
            // Major 2 invariant: NEVER reuse a pending operation belonging to a different scope!
            if subj.pending_destruction_op_id.is_some()
                && subj.pending_destruction_slot != Some(slot)
            {
                return Err(PiiVaultError::EvidenceVerification(format!(
                    "pending destruction operation {:?} for scope {:?} must finish before starting {:?}",
                    subj.pending_destruction_op_id, subj.pending_destruction_slot, slot
                )));
            }
            let open_holds = holds.iter().filter(|h| h.released_at.is_none()).count();
            if slot == DestructionSlot::AllSubjectKeys {
                check_full_shred_eligibility(&subj, open_holds, today_utc_iso)?;
                // Major 1 invariant: enforce SOD-10 strictly BEFORE committing the read fence!
                check_sod10_litigation_release_vs_shred(&holds, shred_actor_id)?;
            }
            if subj.pending_destruction_op_id.is_none() {
                tx.execute(
                    "UPDATE pii_vault_subject
                     SET pending_destruction_op_id = ?3,
                         pending_destruction_slot = ?4,
                         pending_op_state_json = ?5
                     WHERE org_id = ?1 AND id = ?2",
                    params![
                        org_id,
                        subject_id,
                        candidate_op_id,
                        slot.as_sql(),
                        initial_state_json
                    ],
                )
                .map_err(map_sqlite_err)?;
            }
            let (updated, _, _, _) = query_subject_state(&tx, org_id, subject_id)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok((updated, keys, holds))
        })
    }

    fn save_pending_op_state<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        operation_id: &'a str,
        state_json: &'a str,
    ) -> BoxFuture<'a, Result<(), PiiVaultError>> {
        Box::pin(async move {
            let mut g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let tx = g
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE pii_vault_subject
                 SET pending_op_state_json = ?4
                 WHERE org_id = ?1 AND id = ?2 AND pending_destruction_op_id = ?3",
                params![org_id, subject_id, operation_id, state_json],
            )
            .map_err(map_sqlite_err)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(())
        })
    }

    fn commit_destruction_guarded<'a>(
        &'a self,
        act: &'a DestructionActRecord,
        destroyed_at_ms: i64,
        journal_payload_jcs: &'a str,
        correlation_id: &'a str,
        audit_attribution: &'a DestructionAuditAttribution,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>> {
        Box::pin(async move {
            let mut g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let tx = g
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            apply_destruction_in_sqlite_tx(
                &tx,
                act,
                destroyed_at_ms,
                journal_payload_jcs,
                correlation_id,
                audit_attribution,
            )?;
            let (subj, _, _, _) = query_subject_state(&tx, &act.org_id, &act.subject_id)?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(subj)
        })
    }

    fn load_subject_blind_indexes<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<BlindIndexRecord>, PiiVaultError>> {
        Box::pin(async move {
            let g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            query_subject_blind_indexes(&g, org_id, subject_id)
        })
    }

    fn lookup_subjects_by_blind_index<'a>(
        &'a self,
        org_id: &'a str,
        field_kind: BlindIndexFieldKind,
        hmac_sha256_hex: &'a str,
    ) -> BoxFuture<'a, Result<Vec<String>, PiiVaultError>> {
        Box::pin(async move {
            let g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let mut stmt = g
                .prepare(
                    "SELECT DISTINCT subject_id FROM pii_vault_blind_index
                     WHERE org_id = ?1 AND field_kind = ?2 AND hmac_sha256_hex = ?3",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![org_id, field_kind.as_sql(), hmac_sha256_hex], |r| {
                    r.get(0)
                })
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<String>, _>>()
                .map_err(map_sqlite_err)?;
            Ok(rows)
        })
    }

    fn replay_verified_destruction_act<'a>(
        &'a self,
        act: &'a DestructionActRecord,
        journal_payload_jcs: &'a str,
    ) -> BoxFuture<'a, Result<bool, PiiVaultError>> {
        Box::pin(async move {
            let mut g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let tx = g
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let subject_exists: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM pii_vault_subject WHERE org_id = ?1 AND id = ?2",
                    params![act.org_id, act.subject_id],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            if subject_exists == 0 {
                tx.commit().map_err(map_sqlite_err)?;
                return Ok(false);
            }
            let exists_act: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM pii_vault_destruction_act
                     WHERE org_id = ?1 AND subject_id = ?2 AND destroyed_slot = ?3",
                    params![act.org_id, act.subject_id, act.destroyed_slot.as_sql()],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            if exists_act > 0 {
                tx.commit().map_err(map_sqlite_err)?;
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
                &tx,
                act,
                act.created_at,
                journal_payload_jcs,
                &act.operation_id,
                &replay_attr,
            )?;
            tx.commit().map_err(map_sqlite_err)?;
            Ok(true)
        })
    }

    fn list_expired_subject_ids<'a>(
        &'a self,
        org_id: &'a str,
        today_utc_iso: &'a str,
    ) -> BoxFuture<'a, Result<Vec<String>, PiiVaultError>> {
        Box::pin(async move {
            let g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            let mut stmt = g
                .prepare(
                    "SELECT s.id FROM pii_vault_subject s
                     WHERE s.org_id = ?1
                       AND s.vault_status <> 'CRYPTO_SHREDDED'
                       AND s.active_fz402_hold = 0
                       AND s.litigation_hold = 0
                       AND s.effective_retain_until IS NOT NULL
                       AND ?2 > s.effective_retain_until
                       AND NOT EXISTS (
                           SELECT 1 FROM pii_vault_retention_hold h
                           WHERE h.org_id = s.org_id AND h.subject_id = s.id AND h.released_at IS NULL
                       )",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![org_id, today_utc_iso], |r| r.get(0))
                .map_err(map_sqlite_err)?
                .collect::<Result<Vec<String>, _>>()
                .map_err(map_sqlite_err)?;
            Ok(rows)
        })
    }

    fn list_committed_destruction_acts<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<DestructionActRecord>, PiiVaultError>> {
        Box::pin(async move {
            let g = self
                .conn
                .lock()
                .map_err(|_| PiiVaultError::Storage("sqlite mutex poisoned".to_owned()))?;
            query_committed_destruction_acts(&g, org_id)
        })
    }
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
        let subject_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pii_vault_subject WHERE org_id = ?1 AND id = ?2",
                params![act.org_id, act.subject_id],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        if subject_exists == 0 {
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
        let exists_act: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM pii_vault_destruction_act
                 WHERE org_id = ?1 AND subject_id = ?2 AND destroyed_slot = ?3",
                params![act.org_id, act.subject_id, act.destroyed_slot.as_sql()],
                |r| r.get(0),
            )
            .map_err(map_sqlite_err)?;
        if exists_act > 0 {
            tx.commit().map_err(map_sqlite_err)?;
            report.already_applied_count += 1;
            continue;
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
            &tx,
            act,
            act.created_at,
            &entry.journal_payload_jcs,
            &act.operation_id,
            &replay_attr,
        )?;
        tx.commit().map_err(map_sqlite_err)?;
        report.reapplied_count += 1;
    }

    Ok(report)
}
