//! PostgreSQL 19.0 guarded transactional mutations for [`super::PgPiiVaultStore`].

use aifina_org::pii_vault::{
    BlindIndexRecord, DestructionActRecord, DestructionAuditAttribution, DestructionSlot,
    HoldBasis, PiiVaultError, RetentionHoldRecord, SubjectRecord, VaultCipherRecord,
    VaultKeyRecord,
};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use super::queries::map_sqlx_pii_err;

pub(super) async fn register_hold_in_pg(
    conn: &mut PgConnection,
    hold: &RetentionHoldRecord,
) -> Result<(), PiiVaultError> {
    sqlx::query(
        "INSERT INTO public.pii_vault_retention_hold
         (id, org_id, subject_id, hold_basis, hold_ref_id, retain_years_after_release,
          opened_at, released_at, released_by_actor_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&hold.id)
    .bind(&hold.org_id)
    .bind(&hold.subject_id)
    .bind(hold.hold_basis.as_sql())
    .bind(&hold.hold_ref_id)
    .bind(i32::from(hold.retain_years_after_release))
    .bind(hold.opened_at)
    .bind(hold.released_at)
    .bind(&hold.released_by_actor_id)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;

    if hold.released_at.is_none() {
        let q = if hold.hold_basis == HoldBasis::LitigationHold {
            "UPDATE public.pii_vault_subject SET litigation_hold = TRUE WHERE org_id = $1 AND id = $2"
        } else {
            "UPDATE public.pii_vault_subject SET active_fz402_hold = TRUE WHERE org_id = $1 AND id = $2"
        };
        sqlx::query(q)
            .bind(&hold.org_id)
            .bind(&hold.subject_id)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
    }
    Ok(())
}

pub(super) async fn release_hold_in_pg(
    conn: &mut PgConnection,
    org_id: &str,
    subject_id: &str,
    hold_id: &str,
    released_by_actor_id: &str,
    released_at_ms: i64,
    computed_min_retain_until: &str,
) -> Result<(), PiiVaultError> {
    sqlx::query(
        "UPDATE public.pii_vault_retention_hold
         SET released_at = $4, released_by_actor_id = $5
         WHERE org_id = $1 AND subject_id = $2 AND id = $3 AND released_at IS NULL",
    )
    .bind(org_id)
    .bind(subject_id)
    .bind(hold_id)
    .bind(released_at_ms)
    .bind(released_by_actor_id)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;

    let open_fz: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.pii_vault_retention_hold
         WHERE org_id = $1 AND subject_id = $2 AND released_at IS NULL AND hold_basis <> 'LITIGATION_HOLD'",
    )
    .bind(org_id)
    .bind(subject_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;
    let open_lit: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.pii_vault_retention_hold
         WHERE org_id = $1 AND subject_id = $2 AND released_at IS NULL AND hold_basis = 'LITIGATION_HOLD'",
    )
    .bind(org_id)
    .bind(subject_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;

    sqlx::query(
        "UPDATE public.pii_vault_subject
         SET effective_retain_until = CASE
             WHEN effective_retain_until IS NULL OR effective_retain_until < $3 THEN $3
             ELSE effective_retain_until END,
             active_fz402_hold = $4,
             litigation_hold = $5
         WHERE org_id = $1 AND id = $2",
    )
    .bind(org_id)
    .bind(subject_id)
    .bind(computed_min_retain_until)
    .bind(open_fz > 0)
    .bind(open_lit > 0)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;
    Ok(())
}

pub(crate) async fn insert_bundle_in_pg(
    conn: &mut PgConnection,
    subject: &SubjectRecord,
    keys: &[VaultKeyRecord],
    ciphers: &[VaultCipherRecord],
    blind_indexes: &[BlindIndexRecord],
) -> Result<(), PiiVaultError> {
    sqlx::query(
        "INSERT INTO public.pii_vault_subject
         (id, org_id, party_id, subject_category, vault_status, max_retention_basis,
          effective_retain_until, active_fz402_hold, litigation_hold,
          consent_revoked_at, shredded_at, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(&subject.id)
    .bind(&subject.org_id)
    .bind(&subject.party_id)
    .bind(subject.subject_category.as_sql())
    .bind(subject.vault_status.as_sql())
    .bind(subject.max_retention_basis.as_sql())
    .bind(&subject.effective_retain_until)
    .bind(subject.active_statutory_hold)
    .bind(subject.litigation_hold)
    .bind(subject.consent_revoked_at)
    .bind(subject.shredded_at)
    .bind(subject.created_at)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;

    for k in keys {
        sqlx::query(
            "INSERT INTO public.pii_vault_key
             (id, org_id, subject_id, key_slot, kek_version, retention_bucket_id,
              wrapped_dek_blob, dek_sha256_hex, key_state, created_at, destroyed_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(&k.id)
        .bind(&k.org_id)
        .bind(&k.subject_id)
        .bind(k.key_slot.as_sql())
        .bind(i32::try_from(k.kek_version).unwrap_or(1))
        .bind(&k.retention_bucket_id)
        .bind(&k.wrapped_dek_blob)
        .bind(&k.dek_sha256_hex)
        .bind(if k.active { "ACTIVE" } else { "DESTROYED" })
        .bind(k.created_at)
        .bind(k.destroyed_at)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx_pii_err)?;
    }

    for c in ciphers {
        sqlx::query(
            "INSERT INTO public.pii_vault_cipher
             (id, org_id, subject_id, key_id, key_slot, cipher_slot, schema_version,
              cipher_alg, nonce_24b, aad_context, ciphertext_blob, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'XChaCha20-Poly1305', $8, $9, $10, $11)",
        )
        .bind(&c.id)
        .bind(&c.org_id)
        .bind(&c.subject_id)
        .bind(&c.key_id)
        .bind(c.key_slot.as_sql())
        .bind(c.cipher_slot.as_sql())
        .bind(i32::try_from(c.schema_version).unwrap_or(1))
        .bind(&c.nonce_24b)
        .bind(&c.aad_context)
        .bind(&c.ciphertext_blob)
        .bind(c.updated_at)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx_pii_err)?;
    }

    for b in blind_indexes {
        sqlx::query(
            "INSERT INTO public.pii_vault_blind_index
             (id, org_id, subject_id, field_kind, bik_version, hmac_sha256_hex, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(&b.id)
        .bind(&b.org_id)
        .bind(&b.subject_id)
        .bind(b.field_kind.as_sql())
        .bind(i32::try_from(b.index_key_version).unwrap_or(1))
        .bind(&b.hmac_sha256_hex)
        .bind(b.created_at)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx_pii_err)?;
    }
    Ok(())
}

pub(super) async fn check_hr_destruction_hold_in_pg(
    conn: &mut PgConnection,
    org_id: &str,
    subject_id: &str,
    today_utc_iso: &str,
) -> Result<(), PiiVaultError> {
    if !sqlx::query_scalar::<_, bool>("SELECT to_regclass('public.hr_pii_vault') IS NOT NULL")
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx_pii_err)?
    {
        return Ok(());
    }
    let Some(vid): Option<String> =
        sqlx::query_scalar("SELECT id FROM public.hr_pii_vault WHERE org_id=$1 AND subject_id=$2")
            .bind(org_id)
            .bind(subject_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?
    else {
        return Ok(());
    };
    let open: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.hr_employment e JOIN public.hr_person p ON p.org_id=e.org_id AND p.id=e.person_id \
         WHERE p.org_id=$1 AND p.hr_pii_vault_id=$2 AND e.terminated_on IS NULL",
    ).bind(org_id).bind(&vid).fetch_one(&mut *conn).await.map_err(map_sqlx_pii_err)?;
    if open > 0 {
        return Err(PiiVaultError::LegalHoldLocked(
            "active HR employment prevents operational PII destruction".into(),
        ));
    }
    let keys: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.pii_vault_key WHERE org_id=$1 AND subject_id=$2",
    )
    .bind(org_id)
    .bind(subject_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;
    if keys < 2 {
        return Err(PiiVaultError::EvidenceVerification(
            "HR vault subject lacks bound external subject keys".into(),
        ));
    }
    if sqlx::query_scalar::<_, bool>("SELECT to_regclass('public.hr_pay_period_tranche') IS NOT NULL")
        .fetch_one(&mut *conn).await.map_err(map_sqlx_pii_err)?
        && let Some(payout) = sqlx::query_scalar::<_, Option<String>>(
            "SELECT MAX(t.cash_date::text) FROM public.hr_pay_period_tranche t \
             JOIN public.hr_employment e ON e.org_id=t.org_id AND e.id=t.employment_id \
             JOIN public.hr_person p ON p.org_id=e.org_id AND p.id=e.person_id WHERE p.org_id=$1 AND p.hr_pii_vault_id=$2",
        ).bind(org_id).bind(&vid).fetch_one(&mut *conn).await.map_err(map_sqlx_pii_err)?
    {
        aifina_store_sqlite::adapters::payroll::settlement::check_payout_tax_hold(&payout, today_utc_iso)?;
    }
    Ok(())
}

pub(super) async fn apply_destruction_in_pg(
    conn: &mut PgConnection,
    act: &DestructionActRecord,
    destroyed_at_ms: i64,
    journal_payload_jcs: &str,
    correlation_id: &str,
    audit_attribution: &DestructionAuditAttribution,
) -> Result<(), PiiVaultError> {
    match act.destroyed_slot {
        DestructionSlot::OptOperationalDek => {
            sqlx::query(
                "UPDATE public.pii_vault_key
                 SET wrapped_dek_blob = NULL, key_state = 'DESTROYED', destroyed_at = $3
                 WHERE org_id = $1 AND subject_id = $2
                   AND key_slot = 'OPT_OPERATIONAL_DEK' AND key_state = 'ACTIVE'",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .bind(destroyed_at_ms)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
            sqlx::query(
                "UPDATE public.pii_vault_cipher
                 SET ciphertext_blob = NULL, nonce_24b = NULL, updated_at = $3
                 WHERE org_id = $1 AND subject_id = $2 AND cipher_slot = 'OPERATIONAL_PII'",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .bind(destroyed_at_ms)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
            sqlx::query(
                "DELETE FROM public.pii_vault_blind_index
                 WHERE org_id = $1 AND subject_id = $2
                   AND field_kind IN ('PHONE_E164', 'EMAIL_NORM')",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
            let has_hr: bool =
                sqlx::query_scalar("SELECT to_regclass('public.hr_pii_vault') IS NOT NULL")
                    .fetch_one(&mut *conn)
                    .await
                    .map_err(map_sqlx_pii_err)?;
            if has_hr {
                sqlx::query(
                    "UPDATE public.hr_pii_vault SET operational_pii_ciphertext = NULL, updated_at = $3 \
                     WHERE org_id = $1 AND subject_id = $2",
                )
                .bind(&act.org_id)
                .bind(&act.subject_id)
                .bind(destroyed_at_ms)
                .execute(&mut *conn)
                .await
                .map_err(map_sqlx_pii_err)?;
            }
        }
        DestructionSlot::AllSubjectKeys => {
            sqlx::query(
                "UPDATE public.pii_vault_key
                 SET wrapped_dek_blob = NULL, key_state = 'DESTROYED', destroyed_at = $3
                 WHERE org_id = $1 AND subject_id = $2 AND key_state = 'ACTIVE'",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .bind(destroyed_at_ms)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
            sqlx::query(
                "UPDATE public.pii_vault_cipher
                 SET ciphertext_blob = NULL, nonce_24b = NULL, updated_at = $3
                 WHERE org_id = $1 AND subject_id = $2",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .bind(destroyed_at_ms)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
            sqlx::query(
                "DELETE FROM public.pii_vault_blind_index WHERE org_id = $1 AND subject_id = $2",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
        }
    }

    let rec_hash = hex::encode(Sha256::digest(journal_payload_jcs.as_bytes()));
    sqlx::query(
        "INSERT INTO public.sys_audit_record
         (id, created_at, org_id, actor_kind, actor_id, initiator_user_id, action,
          object_type, object_id, new_json, reason, correlation_id, record_hash)
         VALUES ($1, $2, $3, $4, $5, $6, 'pii.subject.destroyed',
                 'pii_vault_subject', $7, $8, $9, $10, $11)
         ON CONFLICT (org_id, id) DO NOTHING",
    )
    .bind(&act.journal_audit_record_id)
    .bind(destroyed_at_ms)
    .bind(&act.org_id)
    .bind(audit_attribution.actor_kind_sql())
    .bind(&audit_attribution.actor_id)
    .bind(&audit_attribution.initiator_user_id)
    .bind(&act.subject_id)
    .bind(journal_payload_jcs)
    .bind(act.destruction_reason_code.as_sql())
    .bind(correlation_id)
    .bind(&rec_hash)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;

    sqlx::query(
        "INSERT INTO public.pii_vault_destruction_act
         (id, org_id, operation_id, act_number, subject_id, destroyed_slot, destroyed_key_sha256,
          destruction_reason_code, ispdn_identifier, destruction_method, executed_by_actor_id,
          ukep_signature_id, vaulter_pdfa_node_ref, journal_extract_node_ref, pdfa_sha256_hex,
          signature_sha256_hex, journal_audit_record_id, retain_act_until, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
    )
    .bind(&act.id)
    .bind(&act.org_id)
    .bind(&act.operation_id)
    .bind(&act.act_number)
    .bind(&act.subject_id)
    .bind(act.destroyed_slot.as_sql())
    .bind(&act.destroyed_key_sha256)
    .bind(act.destruction_reason_code.as_sql())
    .bind(&act.system_identifier)
    .bind(&act.destruction_method)
    .bind(&act.executed_by_actor_id)
    .bind(&act.signature_id)
    .bind(&act.vaulter_pdfa_node_ref)
    .bind(&act.journal_extract_node_ref)
    .bind(&act.pdfa_sha256_hex)
    .bind(&act.signature_sha256_hex)
    .bind(&act.journal_audit_record_id)
    .bind(&act.retain_act_until)
    .bind(act.created_at)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_pii_err)?;

    match act.destroyed_slot {
        DestructionSlot::OptOperationalDek => {
            sqlx::query(
                "UPDATE public.pii_vault_subject
                 SET vault_status = 'RESTRICTED_LEGAL_HOLD',
                     consent_revoked_at = COALESCE(consent_revoked_at, $3),
                     pending_destruction_op_id = NULL,
                     pending_destruction_slot = NULL,
                     pending_op_state_json = NULL
                 WHERE org_id = $1 AND id = $2 AND vault_status <> 'CRYPTO_SHREDDED'",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .bind(destroyed_at_ms)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
        }
        DestructionSlot::AllSubjectKeys => {
            sqlx::query(
                "UPDATE public.pii_vault_subject
                 SET vault_status = 'CRYPTO_SHREDDED',
                     shredded_at = $3,
                     consent_revoked_at = COALESCE(consent_revoked_at, $3),
                     pending_destruction_op_id = NULL,
                     pending_destruction_slot = NULL,
                     pending_op_state_json = NULL
                 WHERE org_id = $1 AND id = $2",
            )
            .bind(&act.org_id)
            .bind(&act.subject_id)
            .bind(destroyed_at_ms)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx_pii_err)?;
        }
    }
    Ok(())
}
