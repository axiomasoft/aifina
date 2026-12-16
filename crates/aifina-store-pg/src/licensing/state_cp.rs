//! Control Plane (`aifina_cp`) `.axlic` application, tamper recording, and CP -> Pod outbox sync.

use aifina_core::{OrgId, ProblemDetails, ProblemViolation, TenantCtx};
use aifina_licensing::{
    OrgQuotaCandidate, PlaneAState, VerifiedAxlicEnvelope, extract_period_ym_from_epoch_secs,
    parse_iso_utc_epoch_secs, select_active_orgs_under_quota,
};
use serde_json::Value;
use sqlx::{PgPool, Row};

use super::PgEntitlementStore;
use crate::placement_router::PodRoute;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

/// Outcome of applying an `.axlic` envelope on the Control Plane (`aifina_cp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CpApplyEnvelopeOutcome {
    /// Sequence advanced and outbox queued for pod delivery.
    AcceptedAdvance {
        /// Accepted sequence.
        envelope_seq: i64,
    },
    /// Exact sequence and payload hash matched stored row.
    IdempotentNoop {
        /// Stored sequence.
        envelope_seq: i64,
    },
    /// Lower sequence rejected (`409 aifina.license.stale_envelope_seq`).
    StaleRejected {
        /// Persisted high-water sequence.
        stored_seq: i64,
        /// Rejected stale sequence.
        incoming_seq: i64,
    },
    /// Lower `tarifflerPolicyEpoch` rejected (`409 aifina.license.stale_policy_epoch`).
    StalePolicyEpoch {
        /// Persisted high-water policy epoch.
        stored_epoch: i64,
        /// Rejected stale policy epoch.
        incoming_epoch: i64,
    },
    /// Conflicting payload at identical sequence -> `ENVELOPE_CONFLICT_QUARANTINE`.
    ConflictQuarantine {
        /// Sequence where conflict occurred.
        stored_seq: i64,
    },
}

/// Applies verified `.axlic` envelope onto `aifina_cp` (`cp_apply_entitlement_envelope`).
pub async fn apply_envelope_to_cp(
    cp_pool: &PgPool,
    verified: &VerifiedAxlicEnvelope,
    plane_a_state: PlaneAState,
    clock_hwm_epoch: i64,
    now_secs: i64,
) -> Result<CpApplyEnvelopeOutcome, ProblemDetails> {
    let p = &verified.envelope.payload;
    let scope_key =
        PgEntitlementStore::scope_key_for(&p.account_id, p.plane_a_instance.instance_id.as_deref());
    let slot_pt_jcs = aifina_core::canonicalize_jcs_string(
        &serde_json::to_value(
            p.plane_c_tariffler
                .slot_paid_through
                .as_ref()
                .unwrap_or(&Default::default()),
        )
        .unwrap_or_else(|_| Value::Object(Default::default())),
    )
    .unwrap_or_else(|_| "{}".to_owned());
    let slots_json = serde_json::to_string(&p.plane_c_tariffler.active_slots)
        .unwrap_or_else(|_| "[\"app:accounting\"]".to_owned());
    let expires_at_epoch = p
        .plane_a_instance
        .expires_at
        .as_deref()
        .map(parse_iso_utc_epoch_secs)
        .transpose()?;
    let grace_until_epoch = expires_at_epoch
        .map(|e| e.saturating_add(i64::from(p.plane_a_instance.grace_days).saturating_mul(86_400)));
    let max_active_orgs = i32::try_from(
        p.plane_c_tariffler
            .quotas
            .max_active_orgs
            .unwrap_or(u32::MAX),
    )
    .unwrap_or(i32::MAX);
    let max_seats = i32::try_from(
        p.plane_c_tariffler
            .quotas
            .max_concurrent_seats
            .unwrap_or(u32::MAX),
    )
    .unwrap_or(i32::MAX);
    let monthly_credits = p
        .plane_c_tariffler
        .quotas
        .monthly_ai_credits_minor
        .parse::<i64>()
        .unwrap_or(0);
    let contour_str = serde_json::to_value(p.plane_a_instance.contour)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "smb_team".to_owned());
    let grace_days = i32::try_from(p.plane_a_instance.grace_days).unwrap_or(14);
    let warn_days = i32::try_from(p.plane_a_instance.warn_before_days).unwrap_or(14);
    let period_ym = extract_period_ym_from_epoch_secs(now_secs);

    let row = sqlx::query(
        r#"
        SELECT outcome, stored_seq, stored_sha256, plane_a_state
        FROM aifina_cp.cp_apply_entitlement_envelope(
            p_account_id => $1, p_scope_key => $2, p_instance_id => $3, p_contour => $4,
            p_envelope_id => $5, p_key_id => $6, p_envelope_seq => $7, p_payload_sha256 => $8,
            p_envelope_jcs => $9, p_ed25519_sig_b64 => $10, p_plane_a_state => $11,
            p_paid_through_period => $12, p_slot_paid_through_jcs => $13,
            p_plane_b_updates_until => $14, p_plane_c_active_slots_json => $15::jsonb,
            p_tariffler_policy_epoch => $16, p_max_active_orgs => $17,
            p_max_concurrent_seats => $18, p_monthly_ai_credits_minor => $19,
            p_expires_at_epoch => $20, p_grace_until_epoch => $21, p_grace_days => $22,
            p_warn_before_days => $23, p_clock_anchor_epoch => $24,
            p_clock_hwm_epoch => $25, p_period_ym => $26
        )
        "#,
    )
    .bind(&p.account_id)
    .bind(&scope_key)
    .bind(p.plane_a_instance.instance_id.as_deref())
    .bind(&contour_str)
    .bind(&p.envelope_id)
    .bind(&verified.envelope.key_id)
    .bind(p.envelope_seq)
    .bind(&verified.payload_sha256_hex)
    .bind(&verified.envelope_jcs)
    .bind(&verified.envelope.signature_ed25519)
    .bind(plane_a_state.as_sql_str())
    .bind(p.plane_a_instance.paid_through_period.as_deref())
    .bind(&slot_pt_jcs)
    .bind(&p.plane_b_regcontent.updates_until)
    .bind(&slots_json)
    .bind(p.plane_c_tariffler.tariffler_policy_epoch)
    .bind(max_active_orgs)
    .bind(max_seats)
    .bind(monthly_credits)
    .bind(expires_at_epoch)
    .bind(grace_until_epoch)
    .bind(grace_days)
    .bind(warn_days)
    .bind(p.plane_a_instance.monotonic_clock_anchor_epoch_sec)
    .bind(clock_hwm_epoch)
    .bind(&period_ym)
    .fetch_one(cp_pool)
    .await
    .map_err(|e| map_sqlx_error(e, &p.account_id).to_problem_details())?;

    let outcome: String = row.get("outcome");
    let stored_seq: i64 = row.get("stored_seq");
    match outcome.as_str() {
        "ACCEPTED_ADVANCE" => Ok(CpApplyEnvelopeOutcome::AcceptedAdvance {
            envelope_seq: p.envelope_seq,
        }),
        "IDEMPOTENT_NOOP" => Ok(CpApplyEnvelopeOutcome::IdempotentNoop {
            envelope_seq: stored_seq,
        }),
        "STALE_ENVELOPE_SEQ" => Ok(CpApplyEnvelopeOutcome::StaleRejected {
            stored_seq,
            incoming_seq: p.envelope_seq,
        }),
        "STALE_POLICY_EPOCH" => Ok(CpApplyEnvelopeOutcome::StalePolicyEpoch {
            stored_epoch: stored_seq,
            incoming_epoch: p.plane_c_tariffler.tariffler_policy_epoch,
        }),
        _ => Ok(CpApplyEnvelopeOutcome::ConflictQuarantine { stored_seq }),
    }
}

/// Records `TAMPER_FAIL_CLOSED` on the Control Plane scope/account (`cp_record_entitlement_tamper`).
pub async fn record_cp_tamper(
    cp_pool: &PgPool,
    account_id: &str,
    scope_key: &str,
    clock_hwm_epoch: i64,
    reason: &str,
) -> Result<(), ProblemDetails> {
    sqlx::query("SELECT aifina_cp.cp_record_entitlement_tamper($1, $2, $3, $4)")
        .bind(account_id)
        .bind(scope_key)
        .bind(clock_hwm_epoch)
        .bind(reason)
        .execute(cp_pool)
        .await
        .map_err(|e| map_sqlx_error(e, account_id).to_problem_details())?;
    Ok(())
}

/// Pulls pending `cp_entitlement_outbox` deliveries for `pod_id`, verifies signature & schema,
/// applies atomically to the pod's `lic_state` + `lic_scope_state` + `lic_clock_anchor`,
/// and marks delivered on CP (repeatable idempotent delivery across pod restarts).
pub async fn sync_cp_outbox_to_pod(
    store: &PgEntitlementStore,
    pod_id: &str,
    pod_rw_pool: &PgPool,
    now_secs: i64,
) -> Result<usize, ProblemDetails> {
    let Some(cp_pool) = store.cp_pool.as_ref() else {
        return Ok(0);
    };
    let rows = sqlx::query(
        r#"
        SELECT outbox_id, envelope_jcs
        FROM aifina_cp.cp_entitlement_outbox
        WHERE target_pod_id = $1 AND status = 'PENDING'
        ORDER BY outbox_id ASC
        LIMIT 100
        "#,
    )
    .bind(pod_id)
    .fetch_all(cp_pool)
    .await
    .map_err(|e| map_sqlx_error(e, pod_id).to_problem_details())?;

    let mut applied = 0usize;
    for r in rows {
        let outbox_id: i64 = r.get("outbox_id");
        let envelope_jcs: String = r.get("envelope_jcs");
        let verified = aifina_licensing::verify_installed_axlic(
            &envelope_jcs,
            &store.config.verifying_keys,
            Some(&store.schema_validator),
        )?;
        super::state_apply::apply_verified_envelope_to_pod_pool(
            store,
            pod_rw_pool,
            &verified,
            now_secs,
        )
        .await?;
        sqlx::query("SELECT aifina_cp.cp_mark_entitlement_outbox_delivered($1)")
            .bind(outbox_id)
            .execute(cp_pool)
            .await
            .map_err(|e| map_sqlx_error(e, pod_id).to_problem_details())?;
        applied += 1;
    }
    Ok(applied)
}

/// Synchronizes `maxActiveOrgs` quota ranking across account orgs protecting any org with an open `close_run`.
pub async fn sync_account_org_quotas_cp_and_pod(
    cp_pool: &PgPool,
    pod_rw_pool: &PgPool,
    ctx: &TenantCtx,
    placement_epoch: i64,
    account_id: &str,
    max_active_orgs: u32,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    let scope_key = PgEntitlementStore::scope_key_for(account_id, None);
    sync_account_org_quotas_cp_and_pod_for_scope(
        cp_pool,
        pod_rw_pool,
        ctx,
        placement_epoch,
        account_id,
        &scope_key,
        max_active_orgs,
        now_secs,
    )
    .await
}

/// Synchronizes `maxActiveOrgs` quota ranking for a specific `scope_key` (preserving `instanceId`
/// bindings for `onprem_enterprise` / `standalone_solo`).
#[allow(clippy::too_many_arguments)]
pub async fn sync_account_org_quotas_cp_and_pod_for_scope(
    cp_pool: &PgPool,
    pod_rw_pool: &PgPool,
    ctx: &TenantCtx,
    placement_epoch: i64,
    account_id: &str,
    scope_key: &str,
    max_active_orgs: u32,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    let rows = sqlx::query(
        r#"
        SELECT org_id, quota_rank, EXTRACT(EPOCH FROM created_at)::BIGINT AS created_epoch
        FROM aifina_cp.cp_tenant_placement
        WHERE tenant_account_id = $1 AND freeze_state = 'ACTIVE'
        ORDER BY quota_rank ASC, org_id ASC
        "#,
    )
    .bind(account_id)
    .fetch_all(cp_pool)
    .await
    .map_err(|e| map_sqlx_error(e, account_id).to_problem_details())?;

    let mut candidates = Vec::with_capacity(rows.len());
    for r in &rows {
        let oid: String = r.get("org_id");
        let qr: i32 = r.get("quota_rank");
        let created_epoch: i64 = r.get("created_epoch");
        let mut has_open = false;
        if let Ok(parsed_oid) = OrgId::parse(&oid) {
            let mut oid_ctx = ctx.clone();
            oid_ctx.org_id = parsed_oid;
            if let Ok(prologue) =
                TenantPrologueCtx::from_verified_tenant_ctx(&oid_ctx, placement_epoch, false)
                && let Ok(mut rtx) =
                    TenantTx::begin(pod_rw_pool, TenantTxPrologue::read(prologue)).await
            {
                has_open = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM public.lic_close_run_admission WHERE org_id = $1 AND status = 'OPEN')",
                )
                .bind(&oid)
                .fetch_one(rtx.conn())
                .await
                .unwrap_or(false);
                let _ = rtx.rollback().await;
            }
        }
        candidates.push(OrgQuotaCandidate {
            org_id: oid,
            quota_rank: qr,
            created_at_secs: created_epoch,
            has_open_close_run: has_open,
        });
    }

    let (_, demoted) = select_active_orgs_under_quota(&candidates, max_active_orgs);
    let my_demoted = demoted.iter().any(|d| d == ctx.org_id.as_str());
    let my_rank = candidates
        .iter()
        .find(|c| c.org_id == ctx.org_id.as_str())
        .map_or(100, |c| c.quota_rank);
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, placement_epoch, false)
        .map_err(|e| e.to_problem_details())?;
    let mut tx = TenantTx::begin(pod_rw_pool, TenantTxPrologue::write(prologue))
        .await
        .map_err(|e| e.to_problem_details())?;
    let bind_id =
        PgEntitlementStore::deterministic_ulid("lic", &format!("bind:{}", ctx.org_id.as_str()));
    sqlx::query("SELECT axioma.lic_bind_org_scope($1, $2, $3, $4, $5, $6, $7)")
        .bind(&bind_id)
        .bind(ctx.org_id.as_str())
        .bind(scope_key)
        .bind(account_id)
        .bind(my_rank)
        .bind(my_demoted)
        .bind(now_secs)
        .execute(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?;
    tx.commit().await.map_err(|e| e.to_problem_details())?;
    Ok(())
}

/// Verifies `envelope_account_id` matches both `ctx.tenant_id` and verified placement (`cp_tenant_placement`
/// or pod `core_organization`), preventing cross-account `.axlic` slot theft.
pub(crate) async fn verify_envelope_account_placement(
    store: &PgEntitlementStore,
    ctx: &TenantCtx,
    route: &PodRoute,
    envelope_account_id: &str,
) -> Result<(), ProblemDetails> {
    if envelope_account_id != ctx.tenant_id.as_str() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            format!(
                "envelope accountId `{envelope_account_id}` does not match authenticated tenant `{}`",
                ctx.tenant_id
            ),
        )
        .with_status(403));
    }
    let placed_account = if store.cp_pool.is_some() || store.router.cp_pool().is_some() {
        store
            .router
            .lookup_tenant_id_for_org(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?
    } else {
        pod_account(ctx, route).await?
    };
    let Some(verified_account) = placed_account else {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            format!(
                "organization `{}` has no verified account placement; refusing .axlic activation",
                ctx.org_id
            ),
        )
        .with_status(403));
    };
    if verified_account != envelope_account_id || verified_account != ctx.tenant_id.as_str() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            format!(
                "envelope accountId `{envelope_account_id}` does not match verified placement account `{verified_account}` for org `{}`",
                ctx.org_id
            ),
        )
        .with_status(403));
    }
    Ok(())
}

pub(crate) async fn pod_account(
    ctx: &TenantCtx,
    route: &PodRoute,
) -> Result<Option<String>, ProblemDetails> {
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)
        .map_err(|e| e.to_problem_details())?;
    let mut rtx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::read(prologue))
        .await
        .map_err(|e| e.to_problem_details())?;
    let res: Option<(Option<String>,)> =
        sqlx::query_as("SELECT tenant_account_id FROM public.core_organization WHERE id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_optional(rtx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?;
    let _ = rtx.rollback().await;
    Ok(res.and_then(|(a,)| a))
}

/// Persists `ENVELOPE_CONFLICT_QUARANTINE` onto the target pod (and all registered pods) before returning 409.
pub(crate) async fn persist_conflict_quarantine_on_pods(
    store: &PgEntitlementStore,
    primary_rw_pool: &PgPool,
    scope_key: &str,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    sqlx::query(
        "SELECT axioma.lic_record_conflict_quarantine($1, 'CONFLICTING_PAYLOAD_SAME_SEQ', $2)",
    )
    .bind(scope_key)
    .bind(now_secs)
    .execute(primary_rw_pool)
    .await
    .map_err(|e| map_sqlx_error(e, scope_key).to_problem_details())?;
    for (_pod_id, pool) in store.router.registered_pod_rw_pools() {
        let _ = sqlx::query(
            "SELECT axioma.lic_record_conflict_quarantine($1, 'CONFLICTING_PAYLOAD_SAME_SEQ', $2)",
        )
        .bind(scope_key)
        .bind(now_secs)
        .execute(&pool)
        .await;
    }
    Ok(())
}

pub(crate) fn stale_envelope_seq_problem(stored_seq: i64, incoming_seq: i64) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.license.stale_envelope_seq",
        format!("STALE_ENVELOPE_SEQ: incoming envelopeSeq {incoming_seq} < stored {stored_seq}"),
    )
    .with_status(409)
    .with_violations(vec![ProblemViolation {
        field: "envelopeSeq".to_owned(),
        code: "STALE_ENVELOPE_SEQ".to_owned(),
        message: format!("Expected envelopeSeq > {stored_seq}"),
    }])
}

pub(crate) fn conflict_quarantine_problem(stored_seq: i64) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.license.envelope_conflict_quarantine",
        format!(
            "ENVELOPE_CONFLICT_QUARANTINE: conflicting payload digest at envelopeSeq {stored_seq}"
        ),
    )
    .with_status(409)
}
