//! SQLite 3.54+ `STRICT` row parsers and read queries for [`super::SqlitePiiVaultStore`].

use aifina_org::pii_vault::store_port::LoadedSubjectState;
use aifina_org::pii_vault::{
    BlindIndexFieldKind, BlindIndexRecord, CipherSlot, DestructionActRecord, DestructionReasonCode,
    DestructionSlot, HoldBasis, KeySlot, PiiVaultError, RetentionBasis, RetentionHoldRecord,
    SubjectCategory, SubjectRecord, VaultCipherRecord, VaultKeyRecord, VaultStatus,
};
use rusqlite::{Connection, OptionalExtension, params};

/// SQLite 3.54+ `STRICT` DDL for `authz_read_audit` and `sys_audit_record` parity in standalone DBs.
pub const SQLITE_PII_AUDIT_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS authz_read_audit (
    id                  TEXT    NOT NULL PRIMARY KEY,
    org_id              TEXT    NOT NULL,
    created_at          INTEGER NOT NULL,
    version             INTEGER NOT NULL DEFAULT 1,
    user_id             TEXT    NOT NULL,
    actor_kind          TEXT    NOT NULL,
    initiator_user_id   TEXT,
    resource_type       TEXT    NOT NULL,
    resource_id         TEXT    NOT NULL,
    sensitivity         TEXT    NOT NULL,
    occurred_at         INTEGER NOT NULL,
    channel             TEXT    NOT NULL,
    row_count           INTEGER NOT NULL DEFAULT 1
) STRICT;
CREATE TABLE IF NOT EXISTS sys_audit_record (
    id                  TEXT    NOT NULL PRIMARY KEY,
    created_at          INTEGER NOT NULL,
    org_id              TEXT    NOT NULL,
    actor_kind          TEXT    NOT NULL,
    actor_id            TEXT    NOT NULL,
    initiator_user_id   TEXT,
    action              TEXT    NOT NULL,
    object_type         TEXT    NOT NULL,
    object_id           TEXT    NOT NULL,
    old_json            TEXT,
    new_json            TEXT,
    reason              TEXT,
    correlation_id      TEXT    NOT NULL,
    prev_record_hash    TEXT,
    record_hash         TEXT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_upd_sys_audit_record
BEFORE UPDATE ON sys_audit_record
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on sys_audit_record is prohibited'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_del_sys_audit_record
BEFORE DELETE ON sys_audit_record
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on sys_audit_record is prohibited'); END;
"#;

pub(super) fn map_sqlite_err(e: rusqlite::Error) -> PiiVaultError {
    let msg = e.to_string();
    if msg.contains("ERR_LEGAL_HOLD_423") || msg.contains("ERR_PII_CORE_DEK_PROTECTED_402FZ") {
        PiiVaultError::LegalHoldLocked(msg)
    } else if msg.contains("ERR_PII_ALREADY_SHREDDED")
        || msg.contains("ERR_PII_DEK_TERMINAL_DESTROYED")
    {
        PiiVaultError::AlreadyShredded(msg)
    } else {
        PiiVaultError::Storage(msg)
    }
}

pub(super) fn parse_subject_category(s: &str) -> SubjectCategory {
    match s {
        "EMPLOYEE" => SubjectCategory::Employee,
        "GPH_CONTRACTOR" => SubjectCategory::GphContractor,
        "SOLE_PROPRIETOR" => SubjectCategory::SoleProprietor,
        "B2C_CLIENT" => SubjectCategory::B2cClient,
        "MCHD_SIGNER" => SubjectCategory::MchdSigner,
        _ => SubjectCategory::Candidate,
    }
}

pub(super) fn parse_vault_status(s: &str) -> VaultStatus {
    match s {
        "RESTRICTED_LEGAL_HOLD" => VaultStatus::RestrictedLegalHold,
        "CRYPTO_SHREDDED" => VaultStatus::CryptoShredded,
        _ => VaultStatus::Active,
    }
}

pub(super) fn parse_retention_basis(s: &str) -> RetentionBasis {
    match s {
        "PDN_CONSENT_3Y" => RetentionBasis::PdnConsent3y,
        "FZ402_NK_5Y" => RetentionBasis::Fz402Nk5y,
        "PRI236_INS_6Y" => RetentionBasis::Pri236Ins6y,
        "NK_LOSS_15Y" => RetentionBasis::NkLoss15y,
        "NK283_LOSS_CARRYFORWARD" => RetentionBasis::Nk283LossCarryforward,
        "FIXED_ASSET_5Y_POST_EXIT" => RetentionBasis::FixedAsset5yPostExit,
        "TAX_AUDIT_ART89_93_HOLD" => RetentionBasis::TaxAuditArt8993Hold,
        "FZ125_HR_50Y" => RetentionBasis::Fz125Hr50y,
        "FZ125_HR_75Y" => RetentionBasis::Fz125Hr75y,
        _ => RetentionBasis::Candidate30d,
    }
}

pub(super) fn parse_hold_basis(s: &str) -> HoldBasis {
    match s {
        "NK283_LOSS_CARRYFORWARD" => HoldBasis::Nk283LossCarryforward,
        "FIXED_ASSET_5Y_POST_EXIT" => HoldBasis::FixedAsset5yPostExit,
        "TAX_AUDIT_ART89_93_HOLD" => HoldBasis::TaxAuditArt8993Hold,
        _ => HoldBasis::LitigationHold,
    }
}

pub(super) fn parse_destruction_slot(s: &str) -> DestructionSlot {
    if s == "ALL_SUBJECT_KEYS" {
        DestructionSlot::AllSubjectKeys
    } else {
        DestructionSlot::OptOperationalDek
    }
}

pub(super) fn parse_reason(s: &str) -> DestructionReasonCode {
    match s {
        "PURPOSE_ACHIEVED_21_4" => DestructionReasonCode::PurposeAchieved214,
        "RETENTION_EXPIRED" => DestructionReasonCode::RetentionExpired,
        _ => DestructionReasonCode::ConsentRevoked215,
    }
}

pub(super) fn query_subject_state(
    conn: &Connection,
    org_id: &str,
    subject_id: &str,
) -> Result<LoadedSubjectState, PiiVaultError> {
    let subj = conn
        .query_row(
            "SELECT id, org_id, party_id, subject_category, vault_status, max_retention_basis,
                    effective_retain_until, active_fz402_hold, litigation_hold,
                    pending_destruction_op_id, pending_destruction_slot, pending_op_state_json,
                    consent_revoked_at, shredded_at, created_at
             FROM pii_vault_subject WHERE org_id = ?1 AND id = ?2",
            params![org_id, subject_id],
            |r| {
                let pending_slot: Option<String> = r.get(10)?;
                Ok(SubjectRecord {
                    id: r.get(0)?,
                    org_id: r.get(1)?,
                    party_id: r.get(2)?,
                    subject_category: parse_subject_category(&r.get::<_, String>(3)?),
                    vault_status: parse_vault_status(&r.get::<_, String>(4)?),
                    max_retention_basis: parse_retention_basis(&r.get::<_, String>(5)?),
                    effective_retain_until: r.get(6)?,
                    active_fz402_hold: r.get::<_, i64>(7)? != 0,
                    litigation_hold: r.get::<_, i64>(8)? != 0,
                    pending_destruction_op_id: r.get(9)?,
                    pending_destruction_slot: pending_slot.as_deref().map(parse_destruction_slot),
                    pending_op_state_json: r.get(11)?,
                    consent_revoked_at: r.get(12)?,
                    shredded_at: r.get(13)?,
                    created_at: r.get(14)?,
                })
            },
        )
        .map_err(map_sqlite_err)?;

    let mut stmt = conn
        .prepare(
            "SELECT id, org_id, subject_id, key_slot, kek_version, retention_bucket_id,
                    wrapped_dek_blob, dek_sha256_hex, key_state, created_at, destroyed_at
             FROM pii_vault_key WHERE org_id = ?1 AND subject_id = ?2",
        )
        .map_err(map_sqlite_err)?;
    let keys = stmt
        .query_map(params![org_id, subject_id], |r| {
            let ks: String = r.get(3)?;
            let state: String = r.get(8)?;
            Ok(VaultKeyRecord {
                id: r.get(0)?,
                org_id: r.get(1)?,
                subject_id: r.get(2)?,
                key_slot: if ks == "CORE_STATUTORY_DEK" {
                    KeySlot::CoreStatutoryDek
                } else {
                    KeySlot::OptOperationalDek
                },
                kek_version: u32::try_from(r.get::<_, i64>(4)?).unwrap_or(1),
                retention_bucket_id: r.get(5)?,
                wrapped_dek_blob: r.get(6)?,
                dek_sha256_hex: r.get(7)?,
                active: state == "ACTIVE",
                created_at: r.get(9)?,
                destroyed_at: r.get(10)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;

    let mut cstmt = conn
        .prepare(
            "SELECT id, org_id, subject_id, key_id, key_slot, cipher_slot, schema_version,
                    nonce_24b, aad_context, ciphertext_blob, updated_at
             FROM pii_vault_cipher WHERE org_id = ?1 AND subject_id = ?2",
        )
        .map_err(map_sqlite_err)?;
    let ciphers = cstmt
        .query_map(params![org_id, subject_id], |r| {
            let ks: String = r.get(4)?;
            let cs: String = r.get(5)?;
            Ok(VaultCipherRecord {
                id: r.get(0)?,
                org_id: r.get(1)?,
                subject_id: r.get(2)?,
                key_id: r.get(3)?,
                key_slot: if ks == "CORE_STATUTORY_DEK" {
                    KeySlot::CoreStatutoryDek
                } else {
                    KeySlot::OptOperationalDek
                },
                cipher_slot: if cs == "CORE_PII" {
                    CipherSlot::CorePii
                } else {
                    CipherSlot::OperationalPii
                },
                schema_version: u32::try_from(r.get::<_, i64>(6)?).unwrap_or(1),
                nonce_24b: r.get(7)?,
                aad_context: r.get(8)?,
                ciphertext_blob: r.get(9)?,
                updated_at: r.get(10)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;

    let mut hstmt = conn
        .prepare(
            "SELECT id, org_id, subject_id, hold_basis, hold_ref_id, retain_years_after_release,
                    opened_at, released_at, released_by_actor_id
             FROM pii_vault_retention_hold WHERE org_id = ?1 AND subject_id = ?2",
        )
        .map_err(map_sqlite_err)?;
    let holds = hstmt
        .query_map(params![org_id, subject_id], |r| {
            Ok(RetentionHoldRecord {
                id: r.get(0)?,
                org_id: r.get(1)?,
                subject_id: r.get(2)?,
                hold_basis: parse_hold_basis(&r.get::<_, String>(3)?),
                hold_ref_id: r.get(4)?,
                retain_years_after_release: u16::try_from(r.get::<_, i64>(5)?).unwrap_or(5),
                opened_at: r.get(6)?,
                released_at: r.get(7)?,
                released_by_actor_id: r.get(8)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;

    Ok((subj, keys, ciphers, holds))
}

pub(super) fn query_committed_destruction_acts(
    conn: &Connection,
    org_id: &str,
) -> Result<Vec<DestructionActRecord>, PiiVaultError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, org_id, operation_id, act_number, subject_id, destroyed_slot,
                    destroyed_key_sha256, destruction_reason_code, ispdn_identifier,
                    destruction_method, executed_by_actor_id, ukep_signature_id,
                    vaulter_pdfa_node_ref, journal_extract_node_ref, pdfa_sha256_hex,
                    signature_sha256_hex, journal_audit_record_id, retain_act_until, created_at
             FROM pii_vault_destruction_act
             WHERE org_id = ?1
             ORDER BY created_at ASC, id ASC",
        )
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![org_id], |r| {
            Ok(DestructionActRecord {
                id: r.get(0)?,
                org_id: r.get(1)?,
                operation_id: r.get(2)?,
                act_number: r.get(3)?,
                subject_id: r.get(4)?,
                destroyed_slot: parse_destruction_slot(&r.get::<_, String>(5)?),
                destroyed_key_sha256: r.get(6)?,
                destruction_reason_code: parse_reason(&r.get::<_, String>(7)?),
                ispdn_identifier: r.get(8)?,
                destruction_method: r.get(9)?,
                executed_by_actor_id: r.get(10)?,
                ukep_signature_id: r.get(11)?,
                vaulter_pdfa_node_ref: r.get(12)?,
                journal_extract_node_ref: r.get(13)?,
                pdfa_sha256_hex: r.get(14)?,
                signature_sha256_hex: r.get(15)?,
                journal_audit_record_id: r.get(16)?,
                retain_act_until: r.get(17)?,
                created_at: r.get(18)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    Ok(rows)
}

pub(super) fn query_destruction_act(
    conn: &Connection,
    org_id: &str,
    subject_id: &str,
    slot: DestructionSlot,
) -> Result<Option<DestructionActRecord>, PiiVaultError> {
    conn.query_row(
        "SELECT id, org_id, operation_id, act_number, subject_id, destroyed_slot,
                destroyed_key_sha256, destruction_reason_code, ispdn_identifier,
                destruction_method, executed_by_actor_id, ukep_signature_id,
                vaulter_pdfa_node_ref, journal_extract_node_ref, pdfa_sha256_hex,
                signature_sha256_hex, journal_audit_record_id, retain_act_until, created_at
         FROM pii_destruction_act
         WHERE org_id = ?1 AND subject_id = ?2 AND destroyed_slot = ?3",
        params![org_id, subject_id, slot.as_sql()],
        |r| {
            Ok(DestructionActRecord {
                id: r.get(0)?,
                org_id: r.get(1)?,
                operation_id: r.get(2)?,
                act_number: r.get(3)?,
                subject_id: r.get(4)?,
                destroyed_slot: parse_destruction_slot(&r.get::<_, String>(5)?),
                destroyed_key_sha256: r.get(6)?,
                destruction_reason_code: parse_reason(&r.get::<_, String>(7)?),
                ispdn_identifier: r.get(8)?,
                destruction_method: r.get(9)?,
                executed_by_actor_id: r.get(10)?,
                ukep_signature_id: r.get(11)?,
                vaulter_pdfa_node_ref: r.get(12)?,
                journal_extract_node_ref: r.get(13)?,
                pdfa_sha256_hex: r.get(14)?,
                signature_sha256_hex: r.get(15)?,
                journal_audit_record_id: r.get(16)?,
                retain_act_until: r.get(17)?,
                created_at: r.get(18)?,
            })
        },
    )
    .optional()
    .map_err(map_sqlite_err)
}

fn parse_blind_index_field_kind(s: &str) -> BlindIndexFieldKind {
    match s {
        "INN_FL_12" => BlindIndexFieldKind::InnFl12,
        "SNILS_11" => BlindIndexFieldKind::Snils11,
        "PHONE_E164" => BlindIndexFieldKind::PhoneE164,
        "EMAIL_NORM" => BlindIndexFieldKind::EmailNorm,
        _ => BlindIndexFieldKind::PassportHash,
    }
}

pub(super) fn query_subject_blind_indexes(
    conn: &Connection,
    org_id: &str,
    subject_id: &str,
) -> Result<Vec<BlindIndexRecord>, PiiVaultError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, org_id, subject_id, field_kind, bik_version, hmac_sha256_hex, created_at
             FROM pii_vault_blind_index
             WHERE org_id = ?1 AND subject_id = ?2
             ORDER BY field_kind, bik_version, id",
        )
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![org_id, subject_id], |r| {
            let fk: String = r.get(3)?;
            Ok(BlindIndexRecord {
                id: r.get(0)?,
                org_id: r.get(1)?,
                subject_id: r.get(2)?,
                field_kind: parse_blind_index_field_kind(&fk),
                bik_version: u32::try_from(r.get::<_, i64>(4)?).unwrap_or(1),
                hmac_sha256_hex: r.get(5)?,
                created_at: r.get(6)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sqlite_err)?;
    Ok(rows)
}
