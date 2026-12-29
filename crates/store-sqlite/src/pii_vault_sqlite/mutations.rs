//! SQLite 3.54+ `STRICT` transactional mutations (`BEGIN IMMEDIATE`) for PII Vault.

use aifina_org::pii_vault::{
    BlindIndexRecord, DestructionActRecord, DestructionAuditAttribution, DestructionSlot,
    PiiVaultError, SubjectRecord, VaultCipherRecord, VaultKeyRecord,
};
use rusqlite::{Transaction, params};
use sha2::{Digest, Sha256};

use super::queries::map_sqlite_err;

pub(crate) fn insert_bundle_in_tx(
    tx: &rusqlite::Connection,
    subject: &SubjectRecord,
    keys: &[VaultKeyRecord],
    ciphers: &[VaultCipherRecord],
    blind_indexes: &[BlindIndexRecord],
) -> Result<(), PiiVaultError> {
    tx.execute(
        "INSERT INTO pii_vault_subject
         (id, org_id, party_id, subject_category, vault_status, max_retention_basis,
          effective_retain_until, active_fz402_hold, litigation_hold,
          consent_revoked_at, shredded_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            subject.id,
            subject.org_id,
            subject.party_id,
            subject.subject_category.as_sql(),
            subject.vault_status.as_sql(),
            subject.max_retention_basis.as_sql(),
            subject.effective_retain_until,
            i64::from(subject.active_statutory_hold),
            i64::from(subject.litigation_hold),
            subject.consent_revoked_at,
            subject.shredded_at,
            subject.created_at
        ],
    )
    .map_err(map_sqlite_err)?;

    for k in keys {
        tx.execute(
            "INSERT INTO pii_vault_key
             (id, org_id, subject_id, key_slot, kek_version, retention_bucket_id,
              wrapped_dek_blob, dek_sha256_hex, key_state, created_at, destroyed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                k.id,
                k.org_id,
                k.subject_id,
                k.key_slot.as_sql(),
                i64::from(k.kek_version),
                k.retention_bucket_id,
                k.wrapped_dek_blob,
                k.dek_sha256_hex,
                if k.active { "ACTIVE" } else { "DESTROYED" },
                k.created_at,
                k.destroyed_at
            ],
        )
        .map_err(map_sqlite_err)?;
    }

    for c in ciphers {
        tx.execute(
            "INSERT INTO pii_vault_cipher
             (id, org_id, subject_id, key_id, key_slot, cipher_slot, schema_version,
              cipher_alg, nonce_24b, aad_context, ciphertext_blob, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'XChaCha20-Poly1305', ?8, ?9, ?10, ?11)",
            params![
                c.id,
                c.org_id,
                c.subject_id,
                c.key_id,
                c.key_slot.as_sql(),
                c.cipher_slot.as_sql(),
                i64::from(c.schema_version),
                c.nonce_24b,
                c.aad_context,
                c.ciphertext_blob,
                c.updated_at
            ],
        )
        .map_err(map_sqlite_err)?;
    }

    for b in blind_indexes {
        tx.execute(
            "INSERT INTO pii_vault_blind_index
             (id, org_id, subject_id, field_kind, bik_version, hmac_sha256_hex, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                b.id,
                b.org_id,
                b.subject_id,
                b.field_kind.as_sql(),
                i64::from(b.index_key_version),
                b.hmac_sha256_hex,
                b.created_at
            ],
        )
        .map_err(map_sqlite_err)?;
    }
    Ok(())
}

pub(super) fn apply_destruction_in_sqlite_tx(
    tx: &Transaction<'_>,
    act: &DestructionActRecord,
    destroyed_at_ms: i64,
    journal_payload_jcs: &str,
    correlation_id: &str,
    audit_attribution: &DestructionAuditAttribution,
) -> Result<(), PiiVaultError> {
    match act.destroyed_slot {
        DestructionSlot::OptOperationalDek => {
            tx.execute(
                "UPDATE pii_vault_key SET wrapped_dek_blob = NULL, key_state = 'DESTROYED', destroyed_at = ?3
                 WHERE org_id = ?1 AND subject_id = ?2 AND key_slot = 'OPT_OPERATIONAL_DEK' AND key_state = 'ACTIVE'",
                params![act.org_id, act.subject_id, destroyed_at_ms],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE pii_vault_cipher SET ciphertext_blob = NULL, nonce_24b = NULL, updated_at = ?3
                 WHERE org_id = ?1 AND subject_id = ?2 AND cipher_slot = 'OPERATIONAL_PII'",
                params![act.org_id, act.subject_id, destroyed_at_ms],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM pii_vault_blind_index
                 WHERE org_id = ?1 AND subject_id = ?2 AND field_kind IN ('PHONE_E164', 'EMAIL_NORM')",
                params![act.org_id, act.subject_id],
            )
            .map_err(map_sqlite_err)?;
            let has_hr: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='hr_pii_vault'",
                    [],
                    |r| r.get(0),
                )
                .map_err(map_sqlite_err)?;
            if has_hr > 0 {
                tx.execute(
                    "UPDATE hr_pii_vault SET operational_pii_ciphertext = NULL, updated_at = ?3 \
                     WHERE org_id = ?1 AND subject_id = ?2",
                    params![act.org_id, act.subject_id, destroyed_at_ms],
                )
                .map_err(map_sqlite_err)?;
            }
        }
        DestructionSlot::AllSubjectKeys => {
            tx.execute(
                "UPDATE pii_vault_key SET wrapped_dek_blob = NULL, key_state = 'DESTROYED', destroyed_at = ?3
                 WHERE org_id = ?1 AND subject_id = ?2 AND key_state = 'ACTIVE'",
                params![act.org_id, act.subject_id, destroyed_at_ms],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "UPDATE pii_vault_cipher SET ciphertext_blob = NULL, nonce_24b = NULL, updated_at = ?3
                 WHERE org_id = ?1 AND subject_id = ?2",
                params![act.org_id, act.subject_id, destroyed_at_ms],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM pii_vault_blind_index WHERE org_id = ?1 AND subject_id = ?2",
                params![act.org_id, act.subject_id],
            )
            .map_err(map_sqlite_err)?;
        }
    }

    let rec_hash = hex::encode(Sha256::digest(journal_payload_jcs.as_bytes()));
    tx.execute(
        "INSERT OR IGNORE INTO sys_audit_record
         (id, created_at, org_id, actor_kind, actor_id, initiator_user_id, action,
          object_type, object_id, new_json, reason, correlation_id, record_hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pii.subject.destroyed',
                 'pii_vault_subject', ?7, ?8, ?9, ?10, ?11)",
        params![
            act.journal_audit_record_id,
            destroyed_at_ms,
            act.org_id,
            audit_attribution.actor_kind_sql(),
            audit_attribution.actor_id,
            audit_attribution.initiator_user_id,
            act.subject_id,
            journal_payload_jcs,
            act.destruction_reason_code.as_sql(),
            correlation_id,
            rec_hash
        ],
    )
    .map_err(map_sqlite_err)?;

    tx.execute(
        "INSERT INTO pii_vault_destruction_act
         (id, org_id, operation_id, act_number, subject_id, destroyed_slot, destroyed_key_sha256,
          destruction_reason_code, ispdn_identifier, destruction_method, executed_by_actor_id,
          ukep_signature_id, vaulter_pdfa_node_ref, journal_extract_node_ref, pdfa_sha256_hex,
          signature_sha256_hex, journal_audit_record_id, retain_act_until, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            act.id,
            act.org_id,
            act.operation_id,
            act.act_number,
            act.subject_id,
            act.destroyed_slot.as_sql(),
            act.destroyed_key_sha256,
            act.destruction_reason_code.as_sql(),
            act.system_identifier,
            act.destruction_method,
            act.executed_by_actor_id,
            act.signature_id,
            act.vaulter_pdfa_node_ref,
            act.journal_extract_node_ref,
            act.pdfa_sha256_hex,
            act.signature_sha256_hex,
            act.journal_audit_record_id,
            act.retain_act_until,
            act.created_at
        ],
    )
    .map_err(map_sqlite_err)?;

    match act.destroyed_slot {
        DestructionSlot::OptOperationalDek => {
            tx.execute(
                "UPDATE pii_vault_subject
                 SET vault_status = 'RESTRICTED_LEGAL_HOLD',
                     consent_revoked_at = COALESCE(consent_revoked_at, ?3),
                     pending_destruction_op_id = NULL,
                     pending_destruction_slot = NULL,
                     pending_op_state_json = NULL
                 WHERE org_id = ?1 AND id = ?2 AND vault_status <> 'CRYPTO_SHREDDED'",
                params![act.org_id, act.subject_id, destroyed_at_ms],
            )
            .map_err(map_sqlite_err)?;
        }
        DestructionSlot::AllSubjectKeys => {
            tx.execute(
                "UPDATE pii_vault_subject
                 SET vault_status = 'CRYPTO_SHREDDED',
                     shredded_at = ?3,
                     consent_revoked_at = COALESCE(consent_revoked_at, ?3),
                     pending_destruction_op_id = NULL,
                     pending_destruction_slot = NULL,
                     pending_op_state_json = NULL
                 WHERE org_id = ?1 AND id = ?2",
                params![act.org_id, act.subject_id, destroyed_at_ms],
            )
            .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

pub(super) fn check_hr_destruction_hold(
    tx: &Transaction<'_>,
    org_id: &str,
    subject_id: &str,
    today_utc_iso: &str,
) -> Result<(), PiiVaultError> {
    let has = |t: &str| {
        tx.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [t],
            |r| r.get::<_, i64>(0),
        )
        .map_err(map_sqlite_err)
    };
    if has("hr_pii_vault")? == 0 {
        return Ok(());
    }
    let Some(vid) = rusqlite::OptionalExtension::optional(tx.query_row(
        "SELECT id FROM hr_pii_vault WHERE org_id=?1 AND subject_id=?2",
        params![org_id, subject_id],
        |r| r.get::<_, String>(0),
    ))
    .map_err(map_sqlite_err)?
    else {
        return Ok(());
    };
    let open: i64 = tx.query_row(
        "SELECT COUNT(*) FROM hr_employment e JOIN hr_person p ON p.org_id=e.org_id AND p.id=e.person_id \
         WHERE p.org_id=?1 AND p.hr_pii_vault_id=?2 AND e.terminated_on IS NULL",
        params![org_id, vid], |r| r.get(0)).map_err(map_sqlite_err)?;
    if open > 0 {
        return Err(PiiVaultError::LegalHoldLocked(
            "active HR employment prevents operational PII destruction".into(),
        ));
    }
    let keys: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM pii_vault_key WHERE org_id=?1 AND subject_id=?2",
            params![org_id, subject_id],
            |r| r.get(0),
        )
        .map_err(map_sqlite_err)?;
    if keys < 2 {
        return Err(PiiVaultError::EvidenceVerification(
            "HR vault subject lacks bound external subject keys".into(),
        ));
    }
    if has("hr_pay_period_tranche")? > 0
        && let Some(payout) = tx.query_row(
            "SELECT MAX(t.cash_date) FROM hr_pay_period_tranche t \
             JOIN hr_employment e ON e.org_id=t.org_id AND e.id=t.employment_id \
             JOIN hr_person p ON p.org_id=e.org_id AND p.id=e.person_id WHERE p.org_id=?1 AND p.hr_pii_vault_id=?2",
            params![org_id, vid], |r| r.get::<_, Option<String>>(0),
        ).map_err(map_sqlite_err)?
    {
        crate::adapters::payroll::settlement::check_payout_tax_hold(&payout, today_utc_iso)?;
    }
    Ok(())
}

/// Opens an in-memory SQLite 3.54 `STRICT` connection bootstrapped with hierarchy and PII Vault DDL.
pub fn open_in_memory_bootstrapped(
    hierarchy_ddl: &str,
    pii_vault_ddl: &str,
) -> Result<super::SqlitePiiVaultStore, PiiVaultError> {
    let conn = rusqlite::Connection::open_in_memory().map_err(map_sqlite_err)?;
    conn.execute_batch(hierarchy_ddl).map_err(map_sqlite_err)?;
    conn.execute_batch(pii_vault_ddl).map_err(map_sqlite_err)?;
    super::SqlitePiiVaultStore::new(conn)
}

/// Ensures `org_id` exists in standalone SQLite `core_organization`.
pub fn ensure_org_seeded(
    store: &super::SqlitePiiVaultStore,
    org_id: &str,
) -> Result<(), PiiVaultError> {
    store.with_conn(|conn| {
        conn.execute(
            "INSERT OR IGNORE INTO core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency)
             VALUES (?1, 1000, 'Standalone Org', 'RU', 'RUB')",
            params![org_id],
        )
        .map_err(map_sqlite_err)?;
        Ok(())
    })
}

/// Persists a `party_party` row in standalone SQLite (using surrogate name for `kind='person'`).
pub fn insert_party_row(
    store: &super::SqlitePiiVaultStore,
    org_id: &str,
    party_id: &str,
    kind: &str,
    name: &str,
    pii_subject_id: Option<&str>,
    created_at_ms: i64,
) -> Result<(), PiiVaultError> {
    ensure_org_seeded(store, org_id)?;
    store.with_conn(|conn| {
        conn.execute(
            "INSERT INTO party_party
             (id, org_id, created_at, kind, name, name_sort_key, pii_subject_id)
             VALUES (?1, ?2, ?3, ?4, ?5, lower(?5), ?6)",
            params![party_id, org_id, created_at_ms, kind, name, pii_subject_id],
        )
        .map_err(map_sqlite_err)?;
        Ok(())
    })
}
