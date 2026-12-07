//! PostgreSQL 19.0 row parsers and RLS-scoped read queries for [`super::PgPiiVaultStore`].

use aifina_org::pii_vault::store_port::LoadedSubjectState;
use aifina_org::pii_vault::{
    BlindIndexFieldKind, BlindIndexRecord, CipherSlot, DestructionActRecord, DestructionReasonCode,
    DestructionSlot, HoldBasis, KeySlot, PiiVaultError, RetentionBasis, RetentionHoldRecord,
    SubjectCategory, SubjectRecord, VaultCipherRecord, VaultKeyRecord, VaultStatus,
};
use sqlx::{PgConnection, Row};

pub(super) fn map_sqlx_pii_err(e: sqlx::Error) -> PiiVaultError {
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

fn parse_subject_category(s: &str) -> SubjectCategory {
    match s {
        "EMPLOYEE" => SubjectCategory::Employee,
        "GPH_CONTRACTOR" => SubjectCategory::GphContractor,
        "SOLE_PROPRIETOR" => SubjectCategory::SoleProprietor,
        "B2C_CLIENT" => SubjectCategory::B2cClient,
        "MCHD_SIGNER" => SubjectCategory::MchdSigner,
        _ => SubjectCategory::Candidate,
    }
}

fn parse_vault_status(s: &str) -> VaultStatus {
    match s {
        "RESTRICTED_LEGAL_HOLD" => VaultStatus::RestrictedLegalHold,
        "CRYPTO_SHREDDED" => VaultStatus::CryptoShredded,
        _ => VaultStatus::Active,
    }
}

fn parse_retention_basis(s: &str) -> RetentionBasis {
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

fn parse_hold_basis(s: &str) -> HoldBasis {
    match s {
        "NK283_LOSS_CARRYFORWARD" => HoldBasis::Nk283LossCarryforward,
        "FIXED_ASSET_5Y_POST_EXIT" => HoldBasis::FixedAsset5yPostExit,
        "TAX_AUDIT_ART89_93_HOLD" => HoldBasis::TaxAuditArt8993Hold,
        _ => HoldBasis::LitigationHold,
    }
}

fn parse_destruction_slot(s: &str) -> DestructionSlot {
    if s == "ALL_SUBJECT_KEYS" {
        DestructionSlot::AllSubjectKeys
    } else {
        DestructionSlot::OptOperationalDek
    }
}

fn parse_reason(s: &str) -> DestructionReasonCode {
    match s {
        "PURPOSE_ACHIEVED_21_4" => DestructionReasonCode::PurposeAchieved214,
        "RETENTION_EXPIRED" => DestructionReasonCode::RetentionExpired,
        _ => DestructionReasonCode::ConsentRevoked215,
    }
}

pub(super) async fn load_subject_state_in_conn(
    conn: &mut PgConnection,
    org_id: &str,
    subject_id: &str,
    for_update: bool,
) -> Result<LoadedSubjectState, PiiVaultError> {
    let sql = if for_update {
        "SELECT id, org_id, party_id, subject_category, vault_status, max_retention_basis,
                effective_retain_until, active_fz402_hold, litigation_hold,
                pending_destruction_op_id, pending_destruction_slot, pending_op_state_json,
                consent_revoked_at, shredded_at, created_at
         FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2 FOR UPDATE"
    } else {
        "SELECT id, org_id, party_id, subject_category, vault_status, max_retention_basis,
                effective_retain_until, active_fz402_hold, litigation_hold,
                pending_destruction_op_id, pending_destruction_slot, pending_op_state_json,
                consent_revoked_at, shredded_at, created_at
         FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2"
    };

    let row = sqlx::query(sql)
        .bind(org_id)
        .bind(subject_id)
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx_pii_err)?;

    let pending_slot: Option<String> = row.try_get(10).map_err(map_sqlx_pii_err)?;
    let subj = SubjectRecord {
        id: row.try_get(0).map_err(map_sqlx_pii_err)?,
        org_id: row.try_get(1).map_err(map_sqlx_pii_err)?,
        party_id: row.try_get(2).map_err(map_sqlx_pii_err)?,
        subject_category: parse_subject_category(
            &row.try_get::<String, _>(3).map_err(map_sqlx_pii_err)?,
        ),
        vault_status: parse_vault_status(&row.try_get::<String, _>(4).map_err(map_sqlx_pii_err)?),
        max_retention_basis: parse_retention_basis(
            &row.try_get::<String, _>(5).map_err(map_sqlx_pii_err)?,
        ),
        effective_retain_until: row.try_get(6).map_err(map_sqlx_pii_err)?,
        active_fz402_hold: row.try_get(7).map_err(map_sqlx_pii_err)?,
        litigation_hold: row.try_get(8).map_err(map_sqlx_pii_err)?,
        pending_destruction_op_id: row.try_get(9).map_err(map_sqlx_pii_err)?,
        pending_destruction_slot: pending_slot.as_deref().map(parse_destruction_slot),
        pending_op_state_json: row.try_get(11).map_err(map_sqlx_pii_err)?,
        consent_revoked_at: row.try_get(12).map_err(map_sqlx_pii_err)?,
        shredded_at: row.try_get(13).map_err(map_sqlx_pii_err)?,
        created_at: row.try_get(14).map_err(map_sqlx_pii_err)?,
    };

    let key_rows = sqlx::query(
        "SELECT id, org_id, subject_id, key_slot, kek_version, retention_bucket_id,
                wrapped_dek_blob, dek_sha256_hex, key_state, created_at, destroyed_at
         FROM public.pii_vault_key WHERE org_id = $1 AND subject_id = $2",
    )
    .bind(org_id)
    .bind(subject_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;
    let mut keys = Vec::with_capacity(key_rows.len());
    for r in key_rows {
        let ks: String = r.try_get(3).map_err(map_sqlx_pii_err)?;
        let st: String = r.try_get(8).map_err(map_sqlx_pii_err)?;
        keys.push(VaultKeyRecord {
            id: r.try_get(0).map_err(map_sqlx_pii_err)?,
            org_id: r.try_get(1).map_err(map_sqlx_pii_err)?,
            subject_id: r.try_get(2).map_err(map_sqlx_pii_err)?,
            key_slot: if ks == "CORE_STATUTORY_DEK" {
                KeySlot::CoreStatutoryDek
            } else {
                KeySlot::OptOperationalDek
            },
            kek_version: u32::try_from(r.try_get::<i32, _>(4).map_err(map_sqlx_pii_err)?)
                .unwrap_or(1),
            retention_bucket_id: r.try_get(5).map_err(map_sqlx_pii_err)?,
            wrapped_dek_blob: r.try_get(6).map_err(map_sqlx_pii_err)?,
            dek_sha256_hex: r.try_get(7).map_err(map_sqlx_pii_err)?,
            active: st == "ACTIVE",
            created_at: r.try_get(9).map_err(map_sqlx_pii_err)?,
            destroyed_at: r.try_get(10).map_err(map_sqlx_pii_err)?,
        });
    }

    let cipher_rows = sqlx::query(
        "SELECT id, org_id, subject_id, key_id, key_slot, cipher_slot, schema_version,
                nonce_24b, aad_context, ciphertext_blob, updated_at
         FROM public.pii_vault_cipher WHERE org_id = $1 AND subject_id = $2",
    )
    .bind(org_id)
    .bind(subject_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;
    let mut ciphers = Vec::with_capacity(cipher_rows.len());
    for r in cipher_rows {
        let ks: String = r.try_get(4).map_err(map_sqlx_pii_err)?;
        let cs: String = r.try_get(5).map_err(map_sqlx_pii_err)?;
        ciphers.push(VaultCipherRecord {
            id: r.try_get(0).map_err(map_sqlx_pii_err)?,
            org_id: r.try_get(1).map_err(map_sqlx_pii_err)?,
            subject_id: r.try_get(2).map_err(map_sqlx_pii_err)?,
            key_id: r.try_get(3).map_err(map_sqlx_pii_err)?,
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
            schema_version: u32::try_from(r.try_get::<i32, _>(6).map_err(map_sqlx_pii_err)?)
                .unwrap_or(1),
            nonce_24b: r.try_get(7).map_err(map_sqlx_pii_err)?,
            aad_context: r.try_get(8).map_err(map_sqlx_pii_err)?,
            ciphertext_blob: r.try_get(9).map_err(map_sqlx_pii_err)?,
            updated_at: r.try_get(10).map_err(map_sqlx_pii_err)?,
        });
    }

    let hold_rows = sqlx::query(
        "SELECT id, org_id, subject_id, hold_basis, hold_ref_id, retain_years_after_release,
                opened_at, released_at, released_by_actor_id
         FROM public.pii_vault_retention_hold WHERE org_id = $1 AND subject_id = $2",
    )
    .bind(org_id)
    .bind(subject_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;
    let mut holds = Vec::with_capacity(hold_rows.len());
    for r in hold_rows {
        holds.push(RetentionHoldRecord {
            id: r.try_get(0).map_err(map_sqlx_pii_err)?,
            org_id: r.try_get(1).map_err(map_sqlx_pii_err)?,
            subject_id: r.try_get(2).map_err(map_sqlx_pii_err)?,
            hold_basis: parse_hold_basis(&r.try_get::<String, _>(3).map_err(map_sqlx_pii_err)?),
            hold_ref_id: r.try_get(4).map_err(map_sqlx_pii_err)?,
            retain_years_after_release: u16::try_from(
                r.try_get::<i32, _>(5).map_err(map_sqlx_pii_err)?,
            )
            .unwrap_or(5),
            opened_at: r.try_get(6).map_err(map_sqlx_pii_err)?,
            released_at: r.try_get(7).map_err(map_sqlx_pii_err)?,
            released_by_actor_id: r.try_get(8).map_err(map_sqlx_pii_err)?,
        });
    }

    Ok((subj, keys, ciphers, holds))
}

pub(super) async fn load_committed_destruction_acts_in_conn(
    conn: &mut PgConnection,
    org_id: &str,
) -> Result<Vec<DestructionActRecord>, PiiVaultError> {
    let rows = sqlx::query(
        "SELECT id, org_id, operation_id, act_number, subject_id, destroyed_slot,
                destroyed_key_sha256, destruction_reason_code, ispdn_identifier,
                destruction_method, executed_by_actor_id, ukep_signature_id,
                vaulter_pdfa_node_ref, journal_extract_node_ref, pdfa_sha256_hex,
                signature_sha256_hex, journal_audit_record_id, retain_act_until, created_at
         FROM public.pii_vault_destruction_act
         WHERE org_id = $1
         ORDER BY created_at ASC, id ASC",
    )
    .bind(org_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(DestructionActRecord {
            id: r.try_get(0).map_err(map_sqlx_pii_err)?,
            org_id: r.try_get(1).map_err(map_sqlx_pii_err)?,
            operation_id: r.try_get(2).map_err(map_sqlx_pii_err)?,
            act_number: r.try_get(3).map_err(map_sqlx_pii_err)?,
            subject_id: r.try_get(4).map_err(map_sqlx_pii_err)?,
            destroyed_slot: parse_destruction_slot(
                &r.try_get::<String, _>(5).map_err(map_sqlx_pii_err)?,
            ),
            destroyed_key_sha256: r.try_get(6).map_err(map_sqlx_pii_err)?,
            destruction_reason_code: parse_reason(
                &r.try_get::<String, _>(7).map_err(map_sqlx_pii_err)?,
            ),
            ispdn_identifier: r.try_get(8).map_err(map_sqlx_pii_err)?,
            destruction_method: r.try_get(9).map_err(map_sqlx_pii_err)?,
            executed_by_actor_id: r.try_get(10).map_err(map_sqlx_pii_err)?,
            ukep_signature_id: r.try_get(11).map_err(map_sqlx_pii_err)?,
            vaulter_pdfa_node_ref: r.try_get(12).map_err(map_sqlx_pii_err)?,
            journal_extract_node_ref: r.try_get(13).map_err(map_sqlx_pii_err)?,
            pdfa_sha256_hex: r.try_get(14).map_err(map_sqlx_pii_err)?,
            signature_sha256_hex: r.try_get(15).map_err(map_sqlx_pii_err)?,
            journal_audit_record_id: r.try_get(16).map_err(map_sqlx_pii_err)?,
            retain_act_until: r.try_get(17).map_err(map_sqlx_pii_err)?,
            created_at: r.try_get(18).map_err(map_sqlx_pii_err)?,
        });
    }
    Ok(out)
}

pub(super) async fn load_destruction_act_in_conn(
    conn: &mut PgConnection,
    org_id: &str,
    subject_id: &str,
    slot: DestructionSlot,
) -> Result<Option<DestructionActRecord>, PiiVaultError> {
    let row = sqlx::query(
        "SELECT id, org_id, operation_id, act_number, subject_id, destroyed_slot,
                destroyed_key_sha256, destruction_reason_code, ispdn_identifier,
                destruction_method, executed_by_actor_id, ukep_signature_id,
                vaulter_pdfa_node_ref, journal_extract_node_ref, pdfa_sha256_hex,
                signature_sha256_hex, journal_audit_record_id, retain_act_until, created_at
         FROM public.pii_destruction_act
         WHERE org_id = $1 AND subject_id = $2 AND destroyed_slot = $3",
    )
    .bind(org_id)
    .bind(subject_id)
    .bind(slot.as_sql())
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;

    let Some(r) = row else {
        return Ok(None);
    };
    Ok(Some(DestructionActRecord {
        id: r.try_get(0).map_err(map_sqlx_pii_err)?,
        org_id: r.try_get(1).map_err(map_sqlx_pii_err)?,
        operation_id: r.try_get(2).map_err(map_sqlx_pii_err)?,
        act_number: r.try_get(3).map_err(map_sqlx_pii_err)?,
        subject_id: r.try_get(4).map_err(map_sqlx_pii_err)?,
        destroyed_slot: parse_destruction_slot(
            &r.try_get::<String, _>(5).map_err(map_sqlx_pii_err)?,
        ),
        destroyed_key_sha256: r.try_get(6).map_err(map_sqlx_pii_err)?,
        destruction_reason_code: parse_reason(
            &r.try_get::<String, _>(7).map_err(map_sqlx_pii_err)?,
        ),
        ispdn_identifier: r.try_get(8).map_err(map_sqlx_pii_err)?,
        destruction_method: r.try_get(9).map_err(map_sqlx_pii_err)?,
        executed_by_actor_id: r.try_get(10).map_err(map_sqlx_pii_err)?,
        ukep_signature_id: r.try_get(11).map_err(map_sqlx_pii_err)?,
        vaulter_pdfa_node_ref: r.try_get(12).map_err(map_sqlx_pii_err)?,
        journal_extract_node_ref: r.try_get(13).map_err(map_sqlx_pii_err)?,
        pdfa_sha256_hex: r.try_get(14).map_err(map_sqlx_pii_err)?,
        signature_sha256_hex: r.try_get(15).map_err(map_sqlx_pii_err)?,
        journal_audit_record_id: r.try_get(16).map_err(map_sqlx_pii_err)?,
        retain_act_until: r.try_get(17).map_err(map_sqlx_pii_err)?,
        created_at: r.try_get(18).map_err(map_sqlx_pii_err)?,
    }))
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

pub(super) async fn load_subject_blind_indexes_in_conn(
    conn: &mut PgConnection,
    org_id: &str,
    subject_id: &str,
) -> Result<Vec<BlindIndexRecord>, PiiVaultError> {
    let rows = sqlx::query(
        "SELECT id, org_id, subject_id, field_kind, bik_version, hmac_sha256_hex, created_at
         FROM public.pii_vault_blind_index
         WHERE org_id = $1 AND subject_id = $2
         ORDER BY field_kind, bik_version, id",
    )
    .bind(org_id)
    .bind(subject_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let fk: String = r.try_get(3).map_err(map_sqlx_pii_err)?;
        out.push(BlindIndexRecord {
            id: r.try_get(0).map_err(map_sqlx_pii_err)?,
            org_id: r.try_get(1).map_err(map_sqlx_pii_err)?,
            subject_id: r.try_get(2).map_err(map_sqlx_pii_err)?,
            field_kind: parse_blind_index_field_kind(&fk),
            bik_version: u32::try_from(r.try_get::<i32, _>(4).map_err(map_sqlx_pii_err)?)
                .unwrap_or(1),
            hmac_sha256_hex: r.try_get(5).map_err(map_sqlx_pii_err)?,
            created_at: r.try_get(6).map_err(map_sqlx_pii_err)?,
        });
    }
    Ok(out)
}
