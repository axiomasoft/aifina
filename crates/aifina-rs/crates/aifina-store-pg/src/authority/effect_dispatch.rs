//! `EffectDispatchGateway` enforcing `INV-AUTH-FENCE-BEFORE-EFFECT`:
//! 1. Verify `RuntimeAuthorityTokenV1` (trusted `kid`, Ed25519+JCS, `issued <= now < expires`, `TTL <= 180s`).
//! 2. Verify current writer authority against the external anchor EVEN for an unexpired token (`409 WRITER_SUPERSEDED_BY_RECOVERY`).
//! 3. Commit `DISPATCHING` intent + `ExternalEffectIdempotencyKey = sha256(origin_lineage_id:org_id:cmd_id)` in Data Plane.
//! 4. Conditionally advance `high_water_effect_seq` in the external anchor BEFORE calling the gateway.
//! 5. Dispatch externally; on ambiguous outcome, query gateway receipt by `idempotency_key` (`SENT_EXTERNAL_RECONCILED` vs `QUARANTINED_AMBIGUOUS`).

use std::collections::BTreeMap;

use aifina_core::{TenantCtx, canonicalize_jcs_string};
use aifina_ports::BoxFuture;
use ed25519_dalek::VerifyingKey;
use sqlx::{PgPool, Row};

use crate::authority::runtime_authority_guard::ExternalAuthorityAnchor;
use crate::authority::runtime_lineage::{RuntimeAuthorityTokenV1, external_effect_idempotency_key};
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

/// External gateway dispatch request payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalEffectSendRequest {
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Deterministic command ID (`cmd_...`).
    pub cmd_id: String,
    /// Monotonic effect sequence (`>= 1`).
    pub effect_seq: i64,
    /// Gateway kind (`"BANK"`, `"EDO"`, `"FISCAL"`, `"TKS"`).
    pub gateway_kind: String,
    /// Canonical JCS payload string.
    pub payload_jcs: String,
}

/// Result returned by an external gateway port (`BankConnectorPort`, `EdoProviderPort`, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalGatewayOutcome {
    /// Gateway confirmed acceptance and returned an external receipt reference.
    Confirmed {
        /// External receipt / message reference.
        external_receipt_ref: String,
    },
    /// Transport timed out or reset before response; caller MUST query receipt, never blind-resend.
    Ambiguous {
        /// Diagnostic failure detail.
        reason: String,
    },
    /// Gateway explicitly rejected before execution.
    Rejected {
        /// Diagnostic rejection detail.
        reason: String,
    },
}

/// Port implemented by external gateways (Bank, 54-FZ, EDO, TKS) supporting idempotent send + receipt query.
pub trait ExternalEffectGatewayPort: Send + Sync {
    /// Sends an external effect keyed by `idempotency_key` (`sha256(origin_lineage_id:org_id:cmd_id)`).
    fn send_effect<'a>(
        &'a self,
        idempotency_key: &'a str,
        req: &'a ExternalEffectSendRequest,
    ) -> BoxFuture<'a, ExternalGatewayOutcome>;

    /// Read-only receipt lookup by `idempotency_key` for ambiguous-send & DR reconciliation.
    fn query_receipt<'a>(
        &'a self,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;
}

/// Final persisted state after [`EffectDispatchGateway::dispatch_effect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchOutcome {
    /// Deterministic external idempotency key.
    pub idempotency_key: String,
    /// Final persisted intent state (`SENT`, `SENT_EXTERNAL_RECONCILED`, `QUARANTINED_AMBIGUOUS`).
    pub state: String,
    /// External receipt reference when confirmed or reconciled.
    pub external_receipt_ref: Option<String>,
}

/// Gateway coordinator enforcing `INV-AUTH-FENCE-BEFORE-EFFECT`.
pub struct EffectDispatchGateway;

impl EffectDispatchGateway {
    /// Executes the full fail-closed dispatch boundary for `req`:
    /// token verify -> live anchor authority check -> DB `DISPATCHING` commit ->
    /// conditional external high-water advance -> gateway send -> ambiguous receipt reconciliation.
    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_effect(
        db_pool: &PgPool,
        ctx: &TenantCtx,
        anchor: &dyn ExternalAuthorityAnchor,
        token: &RuntimeAuthorityTokenV1,
        trusted_keys: &BTreeMap<String, VerifyingKey>,
        gateway: &dyn ExternalEffectGatewayPort,
        req: &ExternalEffectSendRequest,
        now_utc_ms: i64,
    ) -> Result<DispatchOutcome, PgStoreError> {
        // 1. Verify token signature, trusted `kid`, TTL <= 180s, and `issued <= now < expires`.
        let claims = token
            .verify(trusted_keys, now_utc_ms)
            .map_err(PgStoreError::AuthorityFenced)?;
        if claims.org_id != req.org_id {
            return Err(PgStoreError::AuthorityFenced(format!(
                "token org `{}` != request org `{}`",
                claims.org_id, req.org_id
            )));
        }

        // 2. Enforce current writer authority against external anchor EVEN for unexpired tokens!
        anchor.assert_current_writer_authority(&claims).await?;

        // 3. Derive immutable-origin idempotency key (`sha256(origin_lineage_id:org_id:cmd_id)`).
        let idemp_key =
            external_effect_idempotency_key(&claims.origin_lineage_id, &req.org_id, &req.cmd_id);
        let payload_jcs = canonicalize_jcs_string(
            &serde_json::from_str::<serde_json::Value>(&req.payload_jcs)
                .map_err(|e| PgStoreError::Backend(format!("bad payload_jcs: {e}")))?,
        )
        .map_err(|e| PgStoreError::Backend(format!("JCS error: {e}")))?;

        // 4. Lock any existing intent row (`FOR UPDATE`) to prevent blind re-send on ambiguous states!
        let prologue =
            TenantPrologueCtx::from_verified_tenant_ctx(ctx, claims.placement_epoch, false)?;
        let mut tx = TenantTx::begin(db_pool, TenantTxPrologue::write(prologue.clone())).await?;
        tx.assert_write_admission().await?;

        let existing_row = sqlx::query(
            "SELECT state, external_receipt_ref
             FROM public.sys_external_effect_intent
             WHERE org_id = $1 AND cmd_id = $2
             FOR UPDATE",
        )
        .bind(&req.org_id)
        .bind(&req.cmd_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, &req.org_id))?;

        if let Some(row) = existing_row {
            let st: String = row.get("state");
            let receipt_ref: Option<String> = row.get("external_receipt_ref");
            match st.as_str() {
                "SENT" | "SENT_EXTERNAL_RECONCILED" => {
                    tx.commit().await?;
                    return Ok(DispatchOutcome {
                        idempotency_key: idemp_key,
                        state: st,
                        external_receipt_ref: receipt_ref,
                    });
                }
                "DISPATCHING" | "QUARANTINED_AMBIGUOUS" => {
                    // Blocker 7 root invariant: NEVER blindly call `gateway.send_effect` again!
                    // Release DB lock first, then perform read-only `query_receipt` reconciliation.
                    tx.commit().await?;
                    return match gateway.query_receipt(&idemp_key).await {
                        Ok(Some(found_ref)) => {
                            let mut r_tx =
                                TenantTx::begin(db_pool, TenantTxPrologue::write(prologue)).await?;
                            sqlx::query(
                                "UPDATE public.sys_external_effect_intent
                                 SET state = 'SENT_EXTERNAL_RECONCILED',
                                     external_receipt_ref = $3,
                                     updated_at_ms = $4
                                 WHERE org_id = $1 AND cmd_id = $2",
                            )
                            .bind(&req.org_id)
                            .bind(&req.cmd_id)
                            .bind(&found_ref)
                            .bind(now_utc_ms)
                            .execute(r_tx.conn())
                            .await
                            .map_err(|e| map_sqlx_error(e, &req.org_id))?;
                            r_tx.commit().await?;
                            Ok(DispatchOutcome {
                                idempotency_key: idemp_key,
                                state: "SENT_EXTERNAL_RECONCILED".to_owned(),
                                external_receipt_ref: Some(found_ref),
                            })
                        }
                        Ok(None) | Err(_) => {
                            if st != "QUARANTINED_AMBIGUOUS" {
                                let mut q_tx =
                                    TenantTx::begin(db_pool, TenantTxPrologue::write(prologue))
                                        .await?;
                                sqlx::query(
                                    "UPDATE public.sys_external_effect_intent
                                     SET state = 'QUARANTINED_AMBIGUOUS',
                                         updated_at_ms = $3
                                     WHERE org_id = $1 AND cmd_id = $2",
                                )
                                .bind(&req.org_id)
                                .bind(&req.cmd_id)
                                .bind(now_utc_ms)
                                .execute(q_tx.conn())
                                .await
                                .map_err(|e| map_sqlx_error(e, &req.org_id))?;
                                q_tx.commit().await?;
                            }
                            Err(PgStoreError::AuthorityFenced(format!(
                                "ambiguous external effect `{}` quarantined ({st}); receipt unresolved and blind resend forbidden",
                                req.cmd_id
                            )))
                        }
                    };
                }
                "QUEUED" => {}
                other => {
                    let _ = tx.rollback().await;
                    return Err(PgStoreError::AuthorityFenced(format!(
                        "unexpected external effect state `{other}` for `{}`",
                        req.cmd_id
                    )));
                }
            }
        }

        let upsert_res = sqlx::query(
            "INSERT INTO public.sys_external_effect_intent
                 (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch,
                  gateway_kind, payload_jcs, state, external_receipt_ref, updated_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'DISPATCHING', NULL, $9)
             ON CONFLICT (org_id, cmd_id) DO UPDATE SET
                 placement_epoch = EXCLUDED.placement_epoch,
                 writer_epoch    = EXCLUDED.writer_epoch,
                 state           = 'DISPATCHING',
                 updated_at_ms   = EXCLUDED.updated_at_ms
             WHERE public.sys_external_effect_intent.state = 'QUEUED'",
        )
        .bind(&req.org_id)
        .bind(&req.cmd_id)
        .bind(&idemp_key)
        .bind(req.effect_seq)
        .bind(claims.placement_epoch)
        .bind(claims.expected_writer_epoch)
        .bind(&req.gateway_kind)
        .bind(&payload_jcs)
        .bind(now_utc_ms)
        .execute(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, &req.org_id))?;
        if upsert_res.rows_affected() == 0 {
            let _ = tx.rollback().await;
            return Err(PgStoreError::AuthorityFenced(format!(
                "concurrent state change prevented DISPATCHING transition for `{}`",
                req.cmd_id
            )));
        }
        tx.commit().await?;

        // 5. Conditionally advance external anchor high-water strictly BEFORE gateway send.
        anchor
            .advance_high_water_effect_seq(&claims, req.effect_seq, &now_utc_ms.to_string())
            .await?;

        // 6. Advance local Data Plane high-water effect sequence via least-privilege SECURITY DEFINER helper.
        let mut seq_tx =
            TenantTx::begin(db_pool, TenantTxPrologue::write(prologue.clone())).await?;
        sqlx::query("SELECT axioma.advance_runtime_lineage_effect_seq($1, $2, $3)")
            .bind(&req.org_id)
            .bind(req.effect_seq)
            .bind(now_utc_ms)
            .execute(seq_tx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, &req.org_id))?;
        seq_tx.commit().await?;

        // 7. Re-assert current writer authority right before external I/O, then send!
        anchor.assert_current_writer_authority(&claims).await?;
        let outcome = gateway.send_effect(&idemp_key, req).await;

        let (final_state, receipt_ref) = match outcome {
            ExternalGatewayOutcome::Confirmed {
                external_receipt_ref,
            } => ("SENT".to_owned(), Some(external_receipt_ref)),
            ExternalGatewayOutcome::Ambiguous { .. } => {
                match gateway.query_receipt(&idemp_key).await {
                    Ok(Some(found_ref)) => ("SENT_EXTERNAL_RECONCILED".to_owned(), Some(found_ref)),
                    Ok(None) | Err(_) => ("QUARANTINED_AMBIGUOUS".to_owned(), None),
                }
            }
            ExternalGatewayOutcome::Rejected { .. } => ("QUARANTINED_AMBIGUOUS".to_owned(), None),
        };

        let mut fin_tx = TenantTx::begin(db_pool, TenantTxPrologue::write(prologue)).await?;
        let row = sqlx::query(
            "UPDATE public.sys_external_effect_intent
             SET state = $3,
                 external_receipt_ref = COALESCE($4, external_receipt_ref),
                 updated_at_ms = $5
             WHERE org_id = $1 AND cmd_id = $2
             RETURNING state, external_receipt_ref",
        )
        .bind(&req.org_id)
        .bind(&req.cmd_id)
        .bind(&final_state)
        .bind(&receipt_ref)
        .bind(now_utc_ms)
        .fetch_one(fin_tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, &req.org_id))?;
        fin_tx.commit().await?;

        Ok(DispatchOutcome {
            idempotency_key: idemp_key,
            state: row.get("state"),
            external_receipt_ref: row.get("external_receipt_ref"),
        })
    }
}
