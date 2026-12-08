use super::*;

/// Executes `ClaimDisasterRecoveryWriterCommand` against a standalone SQLite database +
/// [`LocalAuthorityAnchor`] + OS Keychain:
/// 1. Validates fresh `HumanActorProof` and owner recovery Ed25519 signature (covering `reconciled_effect_seq`).
/// 2. Persists `FENCED_RECONCILIATION_MODE` (`fenced_read_only = 1`).
/// 3. Reconciles every pending `QUEUED`/`DISPATCHING` intent in `sys_external_effect_intent` via
///    `query_external_receipt(idempotency_key)` -> `SENT_EXTERNAL_RECONCILED` or `QUARANTINED_AMBIGUOUS`.
/// 4. Requires a valid owner-signed [`SqliteSignedReconciliationClearance`] covering at least the
///    observed reconciled high-water sequence before promoting the anchor and clearing the fence to `CLEAN`.
#[allow(clippy::too_many_arguments)]
pub fn claim_disaster_recovery_writer_sqlite<F>(
    conn: &Connection,
    anchor: &mut LocalAuthorityAnchor,
    os_vault: &dyn OsSecretStorePort,
    org_id: &str,
    new_active_lineage_id: String,
    max_external_number_seen: &BTreeMap<String, u64>,
    reconciled_effect_seq: u64,
    human_proof: &HumanActorProof,
    recovery_nonce: &str,
    owner_recovery_signature_hex: &str,
    owner_recovery_pubkey: &VerifyingKey,
    signed_clearance: Option<&SqliteSignedReconciliationClearance>,
    query_external_receipt: F,
    seal_signing_key: &SigningKey,
    now_utc_ms: i64,
) -> Result<SqliteDrPromotionResult, AuthorityAnchorError>
where
    F: Fn(&str) -> Result<Option<String>, String>,
{
    if !human_proof.is_valid_at(now_utc_ms / 1000) {
        return Err(AuthorityAnchorError::InvalidTransition(
            "expired or invalid HumanActorProof for SQLite DR claim".to_owned(),
        ));
    }

    let (origin_lineage_id, cur_lineage, cur_epoch, cur_effect_seq): (String, String, u64, u64) =
        conn.query_row(
            "SELECT origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq
             FROM sys_runtime_lineage WHERE org_id = ?1",
            params![org_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    u64::try_from(r.get::<_, i64>(2)?).unwrap_or(1),
                    u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                ))
            },
        )
        .map_err(|e| AuthorityAnchorError::Io(format!("sys_runtime_lineage load failed: {e}")))?;

    // 1. Owner recovery signature MUST cover orgId, originLineageId, proposedActiveLineageId,
    //    reconciledEffectSeq (decimal string), and recoveryNonce.
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct RecoverySignPayload<'a> {
        org_id: &'a str,
        origin_lineage_id: &'a str,
        proposed_active_lineage_id: &'a str,
        reconciled_effect_seq: String,
        recovery_nonce: &'a str,
    }
    let jcs = canonicalize_jcs_bytes(&RecoverySignPayload {
        org_id,
        origin_lineage_id: &origin_lineage_id,
        proposed_active_lineage_id: &new_active_lineage_id,
        reconciled_effect_seq: reconciled_effect_seq.to_string(),
        recovery_nonce,
    })
    .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
    let sig_bytes = hex::decode(owner_recovery_signature_hex)
        .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
    let sig = Signature::from_bytes(&sig_arr);
    owner_recovery_pubkey
        .verify_strict(&jcs, &sig)
        .map_err(|_| AuthorityAnchorError::InvalidSignature)?;

    // 2. Enter FENCED_RECONCILIATION_MODE in BOTH anchor and SQLite BEFORE touching receipts.
    if anchor.mode() == InstanceWriteMode::ClonedInstanceReadOnly {
        anchor.enter_fenced_reconciliation()?;
    }
    conn.execute(
        "UPDATE sys_runtime_lineage
         SET fenced_read_only = 1,
             reconciliation_status = 'FENCED_RECONCILIATION_MODE',
             updated_at = ?2
         WHERE org_id = ?1",
        params![org_id, now_utc_ms],
    )
    .map_err(|e| AuthorityAnchorError::Io(format!("fencing sys_runtime_lineage failed: {e}")))?;

    // 3. Reconcile all pending QUEUED/DISPATCHING intents via external receipt lookup (0 resends!).
    let pending: Vec<(String, u64, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT cmd_id, effect_seq, state
                 FROM sys_external_effect_intent
                 WHERE org_id = ?1 AND state IN ('QUEUED', 'DISPATCHING')
                 ORDER BY effect_seq ASC",
            )
            .map_err(|e| AuthorityAnchorError::Io(format!("prepare pending intents: {e}")))?;
        let rows = stmt
            .query_map(params![org_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| AuthorityAnchorError::Io(format!("query pending intents: {e}")))?;
        let mut acc = Vec::new();
        for item in rows {
            acc.push(item.map_err(|e| AuthorityAnchorError::Io(e.to_string()))?);
        }
        acc
    };

    let mut max_reconciled_seq = cur_effect_seq.max(anchor.seal().high_water_effect_seq);
    let mut reconciled_count = 0usize;
    let mut quarantined_count = 0usize;

    for (cmd_id, effect_seq, prev_state) in pending {
        let idemp_key =
            desktop_external_effect_idempotency_key(&origin_lineage_id, org_id, &cmd_id);
        let (new_state, receipt_ref) = match query_external_receipt(&idemp_key) {
            Ok(Some(receipt)) => {
                reconciled_count += 1;
                max_reconciled_seq = max_reconciled_seq.max(effect_seq);
                ("SENT_EXTERNAL_RECONCILED", Some(receipt))
            }
            Ok(None) | Err(_) => {
                if prev_state == "DISPATCHING" {
                    quarantined_count += 1;
                    ("QUARANTINED_AMBIGUOUS", None)
                } else {
                    ("QUEUED", None)
                }
            }
        };

        if new_state != prev_state {
            conn.execute(
                "UPDATE sys_external_effect_intent
                 SET state = ?3,
                     external_receipt_ref = COALESCE(?4, external_receipt_ref),
                     updated_at_ms = ?5
                 WHERE org_id = ?1 AND cmd_id = ?2",
                params![
                    org_id,
                    &cmd_id,
                    new_state,
                    receipt_ref.as_deref(),
                    now_utc_ms
                ],
            )
            .map_err(|e| {
                AuthorityAnchorError::Io(format!("reconcile intent update failed: {e}"))
            })?;
        }
    }

    // 4. Require valid owner-signed SqliteSignedReconciliationClearance covering the reconciled sequence!
    let clearance = signed_clearance.ok_or_else(|| {
        AuthorityAnchorError::InvalidTransition(
            "signed reconciliation clearance required before activating Desktop DR writer"
                .to_owned(),
        )
    })?;
    if clearance.org_id != org_id
        || clearance.promoted_lineage_id != new_active_lineage_id
        || clearance.cleared_by_actor_id != human_proof.actor_user_id.as_str()
    {
        return Err(AuthorityAnchorError::InvalidTransition(
            "signed reconciliation clearance target/actor mismatch".to_owned(),
        ));
    }
    if clearance.reconciled_effect_seq < max_reconciled_seq
        || clearance.reconciled_effect_seq < reconciled_effect_seq
    {
        return Err(AuthorityAnchorError::InvalidTransition(format!(
            "clearance reconciled_effect_seq {} < required high-water {}",
            clearance.reconciled_effect_seq,
            max_reconciled_seq.max(reconciled_effect_seq)
        )));
    }
    let clearance_jcs = clearance.verify(owner_recovery_pubkey)?;

    let effective_seq = max_reconciled_seq
        .max(reconciled_effect_seq)
        .max(clearance.reconciled_effect_seq);

    let mut local_state = LocalDbAuthorityState {
        lineage_id: cur_lineage,
        writer_epoch: cur_epoch,
        effect_seq: effective_seq,
        doc_numbers: BTreeMap::new(),
    };

    let next_doc_numbers = anchor.reconcile_doc_sequences_and_promote(
        &mut local_state,
        new_active_lineage_id.clone(),
        max_external_number_seen,
        seal_signing_key,
    )?;

    let promoted_seal: &SignedAuthoritySeal = anchor.seal();
    let tag = compute_lineage_binding_tag(&promoted_seal.payload())?;
    os_vault
        .put_kek(
            &lineage_keychain_key(&new_active_lineage_id),
            &Zeroizing::new(tag),
        )
        .map_err(|e| AuthorityAnchorError::Io(format!("OS keychain rotate failed: {e}")))?;

    conn.execute(
        "UPDATE sys_runtime_lineage
         SET lineage_id = ?2,
             db_writer_epoch = ?3,
             last_external_effect_seq = ?4,
             fenced_read_only = 0,
             reconciliation_status = 'CLEAN',
             last_clearance_jcs = ?5,
             last_clearance_sig_hex = ?6,
             updated_at = ?7
         WHERE org_id = ?1",
        params![
            org_id,
            new_active_lineage_id,
            i64::try_from(local_state.writer_epoch).unwrap_or(i64::MAX),
            i64::try_from(local_state.effect_seq).unwrap_or(i64::MAX),
            clearance_jcs,
            clearance.signature_ed25519_hex.to_ascii_lowercase(),
            now_utc_ms
        ],
    )
    .map_err(|e| AuthorityAnchorError::Io(format!("sys_runtime_lineage update failed: {e}")))?;

    Ok(SqliteDrPromotionResult {
        origin_lineage_id,
        new_active_lineage_id,
        promoted_writer_epoch: local_state.writer_epoch,
        promoted_effect_seq: local_state.effect_seq,
        reconciled_count,
        quarantined_count,
        next_doc_numbers,
    })
}
