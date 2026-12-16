//! PG pod `.axlic` offline/online activation, paired scope loading & integrity verification,
//! and `maxActiveOrgs` quota ranking protecting open `close_run`s.

use aifina_core::{ActorKind, ProblemDetails, TenantCtx};
use aifina_licensing::{
    ClockAnchorCheckInput, EntitlementEvaluationInput, EntitlementStateMachine, EnvelopeSeqOutcome,
    HwRebindRequest, VerifiedAxlicEnvelope, evaluate_envelope_seq, evaluate_tariffler_policy_epoch,
    verify_installed_axlic,
};
use sqlx::{PgPool, Row};

use super::PgEntitlementStore;
use super::diagnostics::PgEntitlementDiagnostics;
use super::state::{LoadedScopeState, TamperOrProblem};
use super::state_cp::{
    CpApplyEnvelopeOutcome, apply_envelope_to_cp, conflict_quarantine_problem,
    persist_conflict_quarantine_on_pods, stale_envelope_seq_problem,
    sync_account_org_quotas_cp_and_pod_for_scope, verify_envelope_account_placement,
};
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

impl PgEntitlementStore {
    pub(crate) async fn load_scope_in_tx(
        &self,
        tx: &mut TenantTx<'_>,
        org_id: &str,
    ) -> Result<Option<LoadedScopeState>, TamperOrProblem> {
        let binding: Option<(String, String, bool)> = sqlx::query_as(
            "SELECT scope_key, account_id, over_quota_demoted FROM public.lic_org_scope_binding WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| TamperOrProblem::Problem(map_sqlx_error(e, org_id).to_problem_details()))?;

        let (scope_key, account_id, over_quota_demoted) = match binding {
            Some(b) => b,
            None => return Ok(None),
        };

        let row = sqlx::query(
            r#"
            SELECT
                s.last_accepted_envelope_seq AS scope_seq,
                s.payload_sha256 AS scope_sha,
                s.signed_envelope_jcs AS scope_jcs,
                s.plane_a_state AS scope_state,
                s.tamper_detected AS scope_tamper,
                s.tamper_reason AS scope_reason,
                c.hwm_epoch_secs AS clock_hwm,
                c.envelope_seq AS clock_seq,
                c.tamper_detected AS clock_tamper,
                l.envelope_seq AS lic_seq,
                l.payload_sha256 AS lic_sha,
                l.verification_state AS lic_ver_state,
                l.signed_envelope_jcs AS lic_jcs,
                l.tamper_detected AS lic_tamper
            FROM public.lic_scope_state s
            LEFT JOIN public.lic_clock_anchor c ON c.scope_key = s.scope_key
            LEFT JOIN public.lic_state l ON l.id = s.lic_state_id
            WHERE s.scope_key = $1
            "#,
        )
        .bind(&scope_key)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| TamperOrProblem::Problem(map_sqlx_error(e, org_id).to_problem_details()))?;

        let Some(r) = row else {
            return Err(TamperOrProblem::Tamper {
                account_id,
                scope_key: scope_key.clone(),
                hwm: 0,
                reason: "MISSING_SCOPE_STATE_FOR_BOUND_ORG".to_owned(),
                problem: ProblemDetails::from_code(
                    "aifina.license.clock_rollback_detected",
                    format!("TAMPER_FAIL_CLOSED: missing lic_scope_state for bound org `{org_id}`"),
                ),
            });
        };

        let scope_seq: i64 = r.get("scope_seq");
        let scope_sha: String = r.get("scope_sha");
        let scope_jcs: String = r.get("scope_jcs");
        let scope_state: String = r.get("scope_state");
        let scope_tamper: bool = r.get("scope_tamper");
        let scope_reason: Option<String> = r.get("scope_reason");
        let clock_hwm: Option<i64> = r.try_get("clock_hwm").ok();
        let clock_seq: Option<i64> = r.try_get("clock_seq").ok();
        let clock_tamper: Option<bool> = r.try_get("clock_tamper").ok();
        let lic_seq: Option<i64> = r.try_get("lic_seq").ok();
        let lic_sha: Option<String> = r.try_get("lic_sha").ok();
        let lic_ver_state: Option<String> = r.try_get("lic_ver_state").ok();
        let lic_jcs: Option<String> = r.try_get("lic_jcs").ok();
        let lic_tamper: Option<bool> = r.try_get("lic_tamper").ok();

        let pair_consistent = clock_hwm.is_some()
            && clock_seq == Some(scope_seq)
            && lic_seq == Some(scope_seq)
            && lic_sha.as_deref() == Some(scope_sha.as_str())
            && lic_jcs.as_deref() == Some(scope_jcs.as_str())
            && lic_ver_state.as_deref() != Some("UNVERIFIED_LOCKED");

        if !pair_consistent {
            let hwm = clock_hwm.unwrap_or(0);
            return Err(TamperOrProblem::Tamper {
                account_id,
                scope_key,
                hwm,
                reason: "PAIR_STATE_MISMATCH_FAIL_CLOSED".to_owned(),
                problem: ProblemDetails::from_code(
                    "aifina.license.clock_rollback_detected",
                    "TAMPER_FAIL_CLOSED: mismatch between lic_clock_anchor, lic_scope_state, and lic_state",
                ),
            });
        }

        let tamper_detected =
            scope_tamper || clock_tamper.unwrap_or(true) || lic_tamper.unwrap_or(true);
        Ok(Some(LoadedScopeState {
            scope_key,
            account_id,
            over_quota_demoted,
            envelope_seq: scope_seq,
            payload_sha256: scope_sha,
            signed_envelope_jcs: scope_jcs,
            scope_plane_a_state: scope_state,
            clock_hwm_epoch: clock_hwm.unwrap_or(0),
            tamper_detected,
            tamper_reason: scope_reason,
        }))
    }

    /// Activates an offline/online signed `.axlic` envelope for `ctx.org_id`.
    pub async fn activate_axlic_for_ctx(
        &self,
        ctx: &TenantCtx,
        raw_axlic_json: &str,
        now_secs: i64,
    ) -> Result<(PgEntitlementDiagnostics, bool), ProblemDetails> {
        if ctx.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "AI/service actors cannot activate or override .axlic license envelopes",
            )
            .with_status(403));
        }

        let verified = verify_installed_axlic(
            raw_axlic_json,
            &self.config.verifying_keys,
            Some(&self.schema_validator),
        )?;
        let p = &verified.envelope.payload;

        let scope_key =
            Self::scope_key_for(&p.account_id, p.plane_a_instance.instance_id.as_deref());
        let route = self
            .router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        verify_envelope_account_placement(self, ctx, &route, &p.account_id).await?;
        let existing_clock: Option<(i64, i64, bool)> = sqlx::query_as(
            "SELECT hwm_epoch_secs, envelope_seq, tamper_detected FROM public.lic_clock_anchor WHERE scope_key = $1",
        )
        .bind(&scope_key)
        .fetch_optional(&route.rw_pool)
        .await
        .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?;

        let stored_hwm = existing_clock.map_or(0, |r| r.0);
        let clock_verdict =
            aifina_licensing::MonotonicClockGuard::evaluate(&ClockAnchorCheckInput {
                os_now_epoch_secs: now_secs,
                stored_hwm_epoch_secs: stored_hwm,
                signed_receipt_utc_secs: None,
                journal_max_posted_secs: None,
                lic_state_updated_secs: None,
                envelope_clock_anchor_secs: Some(
                    p.plane_a_instance.monotonic_clock_anchor_epoch_sec,
                ),
                monotonic_timer_sample: None,
                persisted_tamper_detected: false,
            });
        let next_hwm = match clock_verdict {
            aifina_licensing::ClockGuardVerdict::Valid {
                new_hwm_epoch_secs, ..
            } => new_hwm_epoch_secs,
            aifina_licensing::ClockGuardVerdict::TamperRollbackDetected {
                hwm_epoch_secs,
                problem,
                ..
            } => {
                self.persist_tamper_on_pools(
                    &route.rw_pool,
                    &p.account_id,
                    &scope_key,
                    hwm_epoch_secs,
                    "CLOCK_ROLLBACK",
                    now_secs,
                )
                .await;
                return Err(*problem);
            }
        };

        let eval = EntitlementStateMachine::evaluate_state(&EntitlementEvaluationInput {
            payload: p,
            now_secs,
            expected_instance_id: self.config.local_instance_id.as_deref(),
            local_hw_traits: self.config.local_hw_traits.as_ref(),
            clock_input: ClockAnchorCheckInput {
                os_now_epoch_secs: now_secs,
                stored_hwm_epoch_secs: next_hwm,
                signed_receipt_utc_secs: None,
                journal_max_posted_secs: None,
                lic_state_updated_secs: None,
                envelope_clock_anchor_secs: Some(
                    p.plane_a_instance.monotonic_clock_anchor_epoch_sec,
                ),
                monotonic_timer_sample: None,
                persisted_tamper_detected: false,
            },
            persisted_conflict_quarantine: false,
            over_quota_demoted: false,
            all_paid_periods_closed: false,
        })?;

        if self.cp_pool.is_some() || self.applier_pool.is_some() {
            let cp_pool = self.applier_pool.as_ref().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "dedicated cp_entitlement_applier pool is required for Control Plane entitlement writes",
                )
                .with_status(503)
            })?;
            match apply_envelope_to_cp(cp_pool, &verified, eval.plane_a_state, next_hwm, now_secs)
                .await?
            {
                CpApplyEnvelopeOutcome::ConflictQuarantine { stored_seq } => {
                    persist_conflict_quarantine_on_pods(self, &route.rw_pool, &scope_key, now_secs)
                        .await?;
                    return Err(conflict_quarantine_problem(stored_seq));
                }
                CpApplyEnvelopeOutcome::StaleRejected {
                    stored_seq,
                    incoming_seq,
                } => {
                    return Err(stale_envelope_seq_problem(stored_seq, incoming_seq));
                }
                CpApplyEnvelopeOutcome::StalePolicyEpoch {
                    stored_epoch,
                    incoming_epoch,
                } => {
                    evaluate_tariffler_policy_epoch(stored_epoch, incoming_epoch)?;
                }
                CpApplyEnvelopeOutcome::AcceptedAdvance { .. }
                | CpApplyEnvelopeOutcome::IdempotentNoop { .. } => {}
            }
        }

        let replayed =
            apply_verified_envelope_to_pod_pool(self, &route.rw_pool, &verified, now_secs).await?;

        let prologue =
            TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)
                .map_err(|e| e.to_problem_details())?;
        let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
            .await
            .map_err(|e| e.to_problem_details())?;
        let bind_id = Self::deterministic_ulid("lic", &format!("bind:{}", ctx.org_id.as_str()));
        sqlx::query("SELECT axioma.lic_bind_org_scope($1, $2, $3, $4, 100, FALSE, $5)")
            .bind(&bind_id)
            .bind(ctx.org_id.as_str())
            .bind(&scope_key)
            .bind(&p.account_id)
            .bind(now_secs)
            .execute(tx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?;
        // Advance a non-shrinking pool before acknowledging activation. Existing grants
        // can heartbeat and write immediately, even before the next acquire.
        sqlx::query(
            "UPDATE lic_seat_pools SET envelope_seq=$4,max_concurrent_seats=$5,updated_at=now()
            WHERE tenant_id=$1 AND instance_id=$2 AND product_code=$3
              AND envelope_seq<$4 AND max_concurrent_seats<=$5",
        )
        .bind(&p.account_id)
        .bind(
            p.plane_a_instance
                .instance_id
                .as_deref()
                .unwrap_or("cloud-global"),
        )
        .bind(aifina_licensing::PRODUCT_CODE)
        .bind(p.envelope_seq)
        .bind(i64::from(
            p.plane_c_tariffler
                .quotas
                .max_concurrent_seats
                .unwrap_or(u32::MAX),
        ))
        .execute(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?;
        tx.commit().await.map_err(|e| e.to_problem_details())?;

        if let Some(cp_pool) = self.cp_pool.as_ref() {
            sync_account_org_quotas_cp_and_pod_for_scope(
                cp_pool,
                &route.rw_pool,
                ctx,
                route.placement_epoch,
                &p.account_id,
                &scope_key,
                p.plane_c_tariffler
                    .quotas
                    .max_active_orgs
                    .unwrap_or(u32::MAX),
                now_secs,
            )
            .await?;
        }

        let diag = self.diagnose_for_org(ctx, now_secs).await?;
        Ok((diag, replayed))
    }
}

/// Applies a verified `.axlic` atomically across `(lic_state, lic_scope_state, lic_clock_anchor)` on a pod RW pool.
pub async fn apply_verified_envelope_to_pod_pool(
    store: &PgEntitlementStore,
    pod_rw_pool: &PgPool,
    verified: &VerifiedAxlicEnvelope,
    now_secs: i64,
) -> Result<bool, ProblemDetails> {
    let p = &verified.envelope.payload;
    let scope_key =
        PgEntitlementStore::scope_key_for(&p.account_id, p.plane_a_instance.instance_id.as_deref());
    let existing: Option<(i64, String, i64)> = sqlx::query_as(
        "SELECT last_accepted_envelope_seq, payload_sha256, tariffler_policy_epoch FROM public.lic_scope_state WHERE scope_key = $1",
    )
    .bind(&scope_key)
    .fetch_optional(pod_rw_pool)
    .await
    .map_err(|e| map_sqlx_error(e, &p.account_id).to_problem_details())?;

    if let Some((stored_seq, stored_sha, stored_policy_epoch)) = existing {
        match evaluate_envelope_seq(
            stored_seq,
            Some(&stored_sha),
            p.envelope_seq,
            &verified.payload_sha256_hex,
        ) {
            EnvelopeSeqOutcome::IdempotentNoop => return Ok(true),
            EnvelopeSeqOutcome::StaleRejected {
                stored_seq,
                incoming_seq,
            } => {
                return Err(stale_envelope_seq_problem(stored_seq, incoming_seq));
            }
            EnvelopeSeqOutcome::ConflictQuarantine => {
                sqlx::query(
                    "SELECT axioma.lic_record_conflict_quarantine($1, 'CONFLICTING_PAYLOAD_SAME_SEQ', $2)",
                )
                .bind(&scope_key)
                .bind(now_secs)
                .execute(pod_rw_pool)
                .await
                .map_err(|e| map_sqlx_error(e, &p.account_id).to_problem_details())?;
                return Err(conflict_quarantine_problem(stored_seq));
            }
            EnvelopeSeqOutcome::AcceptedAdvance => {
                evaluate_tariffler_policy_epoch(
                    stored_policy_epoch,
                    p.plane_c_tariffler.tariffler_policy_epoch,
                )?;
            }
        }
    }

    let eval = EntitlementStateMachine::evaluate_state(&EntitlementEvaluationInput {
        payload: p,
        now_secs,
        expected_instance_id: store.config.local_instance_id.as_deref(),
        local_hw_traits: store.config.local_hw_traits.as_ref(),
        clock_input: ClockAnchorCheckInput {
            os_now_epoch_secs: now_secs,
            stored_hwm_epoch_secs: 0,
            signed_receipt_utc_secs: None,
            journal_max_posted_secs: None,
            lic_state_updated_secs: None,
            envelope_clock_anchor_secs: Some(p.plane_a_instance.monotonic_clock_anchor_epoch_sec),
            monotonic_timer_sample: None,
            persisted_tamper_detected: false,
        },
        persisted_conflict_quarantine: false,
        over_quota_demoted: false,
        all_paid_periods_closed: false,
    })?;

    let lic_state_id = PgEntitlementStore::deterministic_ulid("lic", &scope_key);
    let hw_json = if eval.verdict.plane_a.hw_drift {
        let req = HwRebindRequest {
            instance_id: p.plane_a_instance.instance_id.clone().unwrap_or_default(),
            last_accepted_envelope_seq: p.envelope_seq,
            mismatched_traits: eval.verdict.plane_a.hw_mismatched_traits.clone(),
            reason: "HW_DRIFT".to_owned(),
        };
        Some(aifina_core::canonicalize_jcs_string(&req).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        })?)
    } else {
        None
    };

    let row = sqlx::query(
        "SELECT outcome, stored_seq FROM axioma.lic_apply_envelope_atomic($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(&lic_state_id)
    .bind(&scope_key)
    .bind(&p.account_id)
    .bind(p.plane_a_instance.instance_id.as_deref())
    .bind(p.envelope_seq)
    .bind(&verified.payload_sha256_hex)
    .bind(&verified.envelope_jcs)
    .bind(&verified.envelope.key_id)
    .bind(&verified.envelope.signature_ed25519)
    .bind(eval.plane_a_state.as_sql_str())
    .bind(p.plane_c_tariffler.tariffler_policy_epoch)
    .bind(eval.next_clock_hwm_secs)
    .bind(now_secs)
    .bind(hw_json)
    .fetch_one(pod_rw_pool)
    .await
    .map_err(|e| map_sqlx_error(e, &p.account_id).to_problem_details())?;

    let outcome: String = row.get("outcome");
    let stored_val: i64 = row.get("stored_seq");
    match outcome.as_str() {
        "ACCEPTED_ADVANCE" => Ok(false),
        "IDEMPOTENT_NOOP" => Ok(true),
        "STALE_ENVELOPE_SEQ" => Err(stale_envelope_seq_problem(stored_val, p.envelope_seq)),
        "STALE_POLICY_EPOCH" => {
            evaluate_tariffler_policy_epoch(
                stored_val,
                p.plane_c_tariffler.tariffler_policy_epoch,
            )?;
            Ok(false)
        }
        _ => Err(conflict_quarantine_problem(p.envelope_seq)),
    }
}

pub use super::state_cp::sync_account_org_quotas_cp_and_pod;

/// Retrieve the actual signed receipt from the org's verified scope after an installer restart.
pub async fn office_receipt(
    store: &crate::PgEntitlementStore,
    ctx: &TenantCtx,
    now: i64,
) -> Result<String, Box<dyn std::error::Error>> {
    let route = store.router.resolve(ctx.org_id.as_str()).await?;
    let scope = TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)?;
    let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::read(scope)).await?;
    let (_, _, record) = store
        .evaluate_org_in_tx(&mut tx, ctx.org_id.as_str(), now)
        .await?;
    let row = record.ok_or("missing office activation")?;
    if row.account_id != ctx.tenant_id.as_str() || row.tamper_detected {
        return Err("invalid office activation".into());
    }
    tx.commit().await?;
    Ok(row.signed_envelope_jcs)
}
