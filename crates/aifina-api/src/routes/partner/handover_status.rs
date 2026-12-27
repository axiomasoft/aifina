//! Read-only handover progress endpoint (`GET /api/v1/partner/clients/{clientOrgId}/handover/status`, `I43a`).
//!
//! Security & honesty guarantees (`Z97`, `Z98`, `Z100`, `Z101`, `Z102`, `Z94`):
//! - Pure read-only GET: zero writes, zero `CommandBus` dispatches, zero `.axlic` issuance.
//! - Requires authenticated `ActorKind::Human`, matching `client_org_id == pctx.tenant_ctx.org_id`,
//!   zero partner staff context/binding, Owner/CEO role, and live Control Plane `verify_owner_and_eio`.
//! - Links `CommandBus` receipt, Control Plane handover record, individual outbox tasks
//!   (`POD_REVOKE`, `KEK_REWRAP`, `DIRECT_AXLIC_ISSUE`), MChD revocation status, license basis,
//!   unavailable dependencies, and support channel (without promising an SLA when unconfigured).
//! - Legacy `status == "COMPLETED"` with `MCHD_REVOKE_PENDING` or DB-flag-only `KEK_REWRAP`
//!   (missing external KMS receipt + owner readability proof) keeps `externalPending = true`
//!   and leaves verification open (`Z100`).
//! - Fallback latest-history lookups are explicitly marked `isHistoricalOnly = true` so past
//!   handover of firm C never confirms a fresh request (`Z98`).

use std::sync::Arc;

use aifina_core::{ActorKind, ProblemDetails};
use aifina_partners::PartnerError;
use aifina_ports::BoxFuture;
use aifina_store_pg::{
    GRACE_BASIS_GRANTED, HandoverCommandReceiptSummary, HandoverOutboxStepDetail,
    HandoverStatusSnapshot,
};
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::handover::{
    ActiveEngagementBinding, HandoverControlPlane, HandoverRuntimeFlags, json_problem,
    unavailable_response,
};
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

#[cfg(test)]
#[path = "handover_status_tests.rs"]
mod tests;

/// Wire schema identifier for the handover progress read contract.
pub const HANDOVER_STATUS_SCHEMA: &str = "partner.handover.status.v1";

/// Separate full-archive export base path (`Z94`).
pub const ORG_ARCHIVE_PATH: &str = "/api/v1/org/archive/exports";

/// Optional lookup query parameters for `GET /api/v1/partner/clients/{clientOrgId}/handover/status`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoverStatusQuery {
    /// Exact idempotency key to locate a handover after lost HTTP response (`Z97`/`Z98`).
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Exact handover identifier (`hnd_...`), always scoped to `client_org_id`.
    #[serde(default)]
    pub handover_id: Option<String>,
}

/// Active partner engagement view returned alongside handover progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveEngagementView {
    /// Active partner firm identifier (`prt_...`).
    pub partner_firm_id: String,
    /// Active partner grant identifier (`grt_...`).
    pub grant_id: String,
    /// Current engagement epoch.
    pub engagement_epoch: i64,
}

/// Linked `CommandBus` receipt view (`public.cmd_receipt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoverCommandReceiptView {
    /// Command receipt identifier.
    pub receipt_id: String,
    /// Stored idempotency key (`{key}:cmd`).
    pub idempotency_key: String,
    /// Registered command key (`partner.client.handover`).
    pub command_type: String,
    /// Persisted receipt status.
    pub status: String,
    /// HTTP status code recorded in the receipt (`None` while command is still in flight/ambiguous).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<i64>,
}

/// Progress summary of a single persisted Control Plane handover record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoverProgressView {
    /// Handover identifier (`hnd_...`).
    pub handover_id: String,
    /// Idempotency key bound to `(org_id, idempotency_key)`.
    pub idempotency_key: String,
    /// Explicit handover intent (`TERMINATE_PARTNER_HANDOVER`).
    pub intent: String,
    /// Terminated partner firm identifier (`prt_...`).
    pub partner_firm_id: String,
    /// Terminated grant identifier (`grt_...`).
    pub revoked_grant_id: String,
    /// Engagement epoch prior to handover.
    pub old_engagement_epoch: i64,
    /// Engagement epoch after handover.
    pub new_engagement_epoch: i64,
    /// Persisted `cp_partner_handover.status`.
    pub status: String,
    /// Clarification when legacy `COMPLETED` still has unconfirmed external tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_status_note: Option<String>,
    /// `true` when returned via fallback latest-history lookup without exact key/id match.
    pub is_historical_only: bool,
    /// Whether `POD_REVOKE` flag is persisted on the handover row.
    pub pod_revoked: bool,
    /// Whether `KEK_REWRAP` DB flag is persisted on the handover row.
    pub kek_rewrapped_flag: bool,
    /// Persisted direct `.axlic` envelope identifier, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_axlic_id: Option<String>,
}

/// Individual step status combining DB flag and external executor receipt verification (`Z100`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoverStepView {
    /// Step name (`POD_REVOKE`, `KEK_REWRAP`, `DIRECT_AXLIC_ISSUE`, `MCHD_REVOKE`).
    pub step_name: String,
    /// Raw status stored in Control Plane.
    pub db_status: String,
    /// Effective status after verifying external receipts.
    pub effective_status: String,
    /// Whether the step is confirmed by authoritative evidence.
    pub receipt_confirmed: bool,
    /// Whether an external executor receipt is required to close verification.
    pub external_receipt_required: bool,
    /// Worker claim attempt count for this step.
    pub attempt_count: i32,
    /// Optional human-readable explanation for incomplete or unconfirmed state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Unavailable runtime dependency reported explicitly without silent fallback (`Z97`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnavailableStepView {
    /// Missing or paused dependency/step identifier.
    pub step: String,
    /// Stable machine-readable problem code.
    pub reason_code: String,
    /// Human-readable reason.
    pub detail: String,
}

/// Persisted license grace basis separated from paid subscription term (`Z101`/`Z102`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoverLicenseBasisView {
    /// Policy basis status (`GRANTED`, `SUSPENDED_NO_BASIS`, `HOLD_VERIFY_TERM`).
    pub grace_basis_status: String,
    /// Handover decision timestamp (Unix seconds UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis_started_at_secs: Option<i64>,
    /// Handover grace boundary timestamp (Unix seconds UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_until_secs: Option<i64>,
    /// Grant-level grace boundary timestamp (Unix seconds UTC) for cross-check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_grace_secs: Option<i64>,
    /// Paid subscription boundary timestamp (Unix seconds UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_through_secs: Option<i64>,
    /// `true` when handover and grant grace timestamps diverge.
    pub grant_grace_mismatch: bool,
    /// Issued direct `.axlic` envelope identifier, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_axlic_id: Option<String>,
    /// `true` when term consistency and outbox confirmation are both verified.
    pub term_verified: bool,
}

/// Separate external MChD revocation task state (`Z100`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MchdRevocationView {
    /// External revocation task identifier.
    pub task_id: String,
    /// Task status (`MCHD_REVOKE_PENDING` or `MCHD_REVOKED`).
    pub status: String,
    /// `true` only after external revocation receipt is confirmed.
    pub external_confirmed: bool,
}

/// Read-only response body for `GET /api/v1/partner/clients/{clientOrgId}/handover/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoverStatusResponse {
    /// Contract schema identifier (`partner.handover.status.v1`).
    pub schema: String,
    /// Authenticated client organization identifier (`org_...`).
    pub org_id: String,
    /// High-level lookup state (`NO_ACTIVE_ENGAGEMENT`, `ACTIVE_ENGAGEMENT`, `HANDOVER_FOUND`, `NOT_FOUND`).
    pub state: String,
    /// Current active partner engagement, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_engagement: Option<ActiveEngagementView>,
    /// Matched Control Plane handover record, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<HandoverProgressView>,
    /// Linked `CommandBus` receipt, if readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_receipt: Option<HandoverCommandReceiptView>,
    /// Per-step progress breakdown.
    pub steps: Vec<HandoverStepView>,
    /// Unavailable dependencies detected at read time.
    pub unavailable_steps: Vec<UnavailableStepView>,
    /// Persisted grace basis separated from paid period.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_basis: Option<HandoverLicenseBasisView>,
    /// External MChD revocation tracking state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mchd_revocation: Option<MchdRevocationView>,
    /// `true` when external revocation or KEK rewrap receipt is still pending.
    pub external_pending: bool,
    /// Last confirmed handover step identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_step: Option<String>,
    /// Stable operation reference for the last confirmed step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_operation: Option<String>,
    /// Deterministic next safe action for owner UI.
    pub next_safe_action: String,
    /// Configured support channel identifier, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_channel: Option<String>,
    /// Explicit availability notice (`support_channel_available` or `support_unavailable_no_sla`).
    pub service_notice: String,
    /// Always `true`: full organization archive export (`Z94`) is a separate right.
    pub archive_access_separate: bool,
    /// Separate archive export route base path (`Z94`).
    pub archive_path: String,
    /// Read timestamp (Unix seconds UTC).
    pub checked_at_secs: i64,
}

/// Dependency flags observed at read time without invoking external mutations.
#[derive(Debug, Clone, Default)]
pub(crate) struct HandoverDependencyHealth {
    pub paused: bool,
    pub has_axlic_issuer: bool,
    pub has_snapshot_provider: bool,
    pub has_epoch_repo: bool,
    pub support_channel: Option<String>,
}

/// Bundled read context passed to [`build_handover_status_response`].
pub(crate) struct HandoverStatusBuildCtx<'a> {
    pub deps: &'a HandoverDependencyHealth,
    pub checked_at_secs: i64,
    pub explicit_lookup: bool,
}

/// Read-only storage port for handover status checks (implemented by `PgPartnerHandoverRepository`).
pub(crate) trait HandoverStatusReader: Send + Sync {
    fn read_status_snapshot<'a>(
        &'a self,
        org_id: &'a str,
        idempotency_key: Option<&'a str>,
        handover_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<HandoverStatusSnapshot>, PartnerError>>;

    fn read_command_receipt<'a>(
        &'a self,
        org_id: &'a str,
        tenant_account_id: &'a str,
        actor_id: &'a str,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<HandoverCommandReceiptSummary>, PartnerError>>;
}

impl HandoverStatusReader for aifina_store_pg::PgPartnerHandoverRepository {
    fn read_status_snapshot<'a>(
        &'a self,
        org_id: &'a str,
        idempotency_key: Option<&'a str>,
        handover_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<HandoverStatusSnapshot>, PartnerError>> {
        Box::pin(Self::read_handover_status_snapshot(
            self,
            org_id,
            idempotency_key,
            handover_id,
        ))
    }

    fn read_command_receipt<'a>(
        &'a self,
        org_id: &'a str,
        tenant_account_id: &'a str,
        actor_id: &'a str,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<HandoverCommandReceiptSummary>, PartnerError>> {
        Box::pin(Self::read_handover_command_receipt(
            self,
            org_id,
            tenant_account_id,
            actor_id,
            idempotency_key,
        ))
    }
}

pub(super) fn handover_status_router() -> Router<Arc<ApiState>> {
    Router::new().route(
        "/api/v1/partner/clients/{clientOrgId}/handover/status",
        get(handle_get_handover_status),
    )
}

fn has_verified_kek_receipt(result_jcs: &str) -> bool {
    let Ok(val) = serde_json::from_str::<Value>(result_jcs) else {
        return false;
    };
    let receipt_id = val
        .get("receiptId")
        .or_else(|| val.get("kmsReceiptId"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let readable = val
        .get("ownerReadabilityVerified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    receipt_id && readable
}

fn collect_unavailable_steps(deps: &HandoverDependencyHealth) -> Vec<UnavailableStepView> {
    let mut out = Vec::new();
    if deps.paused {
        out.push(UnavailableStepView {
            step: "handover_paused".to_owned(),
            reason_code: "aifina.partner.handover_paused".to_owned(),
            detail: "new handovers are temporarily paused; inspect existing status or support"
                .to_owned(),
        });
    }
    if !deps.has_axlic_issuer {
        out.push(UnavailableStepView {
            step: "axlic_issuer".to_owned(),
            reason_code: "aifina.partner.service_unavailable".to_owned(),
            detail: "AxlicIssuerService is not configured on this node".to_owned(),
        });
    }
    if !deps.has_snapshot_provider {
        out.push(UnavailableStepView {
            step: "entitlement_snapshot".to_owned(),
            reason_code: "aifina.partner.service_unavailable".to_owned(),
            detail: "handover Tariffler snapshot provider is not configured".to_owned(),
        });
    }
    if !deps.has_epoch_repo {
        out.push(UnavailableStepView {
            step: "engagement_epoch_repository".to_owned(),
            reason_code: "aifina.partner.service_unavailable".to_owned(),
            detail: "partner engagement epoch repository is not configured".to_owned(),
        });
    }
    out
}

fn find_step<'a>(
    steps: &'a [HandoverOutboxStepDetail],
    name: &str,
) -> Option<&'a HandoverOutboxStepDetail> {
    steps.iter().find(|s| s.step_name == name)
}

/// Pure projection assembling `HandoverStatusResponse` from CP state, pod receipt, and runtime deps.
pub(crate) fn build_handover_status_response(
    org_id: &str,
    active: Option<ActiveEngagementBinding>,
    snapshot: Option<HandoverStatusSnapshot>,
    receipt: Option<HandoverCommandReceiptSummary>,
    mut unavailable_steps: Vec<UnavailableStepView>,
    ctx: &HandoverStatusBuildCtx<'_>,
) -> HandoverStatusResponse {
    let deps = ctx.deps;
    let checked_at_secs = ctx.checked_at_secs;
    let explicit_lookup = ctx.explicit_lookup;
    unavailable_steps.extend(collect_unavailable_steps(deps));
    let service_notice = if deps.support_channel.is_some() {
        "support_channel_available"
    } else {
        "support_unavailable_no_sla"
    }
    .to_owned();

    let active_engagement = active.map(|a| ActiveEngagementView {
        partner_firm_id: a.partner_firm_id,
        grant_id: a.grant_id,
        engagement_epoch: a.engagement_epoch,
    });

    let Some(snap) = snapshot else {
        let state = if explicit_lookup {
            "NOT_FOUND"
        } else if active_engagement.is_some() {
            "ACTIVE_ENGAGEMENT"
        } else {
            "NO_ACTIVE_ENGAGEMENT"
        };
        let next_safe_action = if !unavailable_steps.is_empty() && active_engagement.is_some() {
            "CONTACT_SUPPORT"
        } else if active_engagement.is_some() {
            "REVIEW_AND_CONFIRM"
        } else {
            "NO_ACTION"
        };
        return HandoverStatusResponse {
            schema: HANDOVER_STATUS_SCHEMA.to_owned(),
            org_id: org_id.to_owned(),
            state: state.to_owned(),
            active_engagement,
            handover: None,
            command_receipt: receipt.map(map_receipt),
            steps: Vec::new(),
            unavailable_steps,
            license_basis: None,
            mchd_revocation: None,
            external_pending: false,
            last_confirmed_step: None,
            last_confirmed_operation: None,
            next_safe_action: next_safe_action.to_owned(),
            support_channel: deps.support_channel.clone(),
            service_notice,
            archive_access_separate: true,
            archive_path: ORG_ARCHIVE_PATH.to_owned(),
            checked_at_secs,
        };
    };

    let pod_outbox = find_step(&snap.outbox_steps, "POD_REVOKE");
    let pod_db_status = pod_outbox.map_or("MISSING", |s| s.status.as_str());
    let pod_confirmed = snap.pod_revoked && pod_db_status == "COMPLETED";
    let pod_view = HandoverStepView {
        step_name: "POD_REVOKE".to_owned(),
        db_status: pod_db_status.to_owned(),
        effective_status: if pod_confirmed {
            "CONFIRMED"
        } else {
            pod_db_status
        }
        .to_owned(),
        receipt_confirmed: pod_confirmed,
        external_receipt_required: false,
        attempt_count: pod_outbox.map_or(0, |s| s.attempt_count),
        detail: (!pod_confirmed)
            .then(|| "pod session/token cutover pending confirmation".to_owned()),
    };

    let kek_outbox = find_step(&snap.outbox_steps, "KEK_REWRAP");
    let kek_db_status = kek_outbox.map_or("MISSING", |s| s.status.as_str());
    let kek_receipt_ok = kek_outbox.is_some_and(|s| has_verified_kek_receipt(&s.result_jcs));
    let (kek_effective, kek_detail) = if kek_receipt_ok {
        ("CONFIRMED", None)
    } else if snap.kek_rewrapped || kek_db_status == "COMPLETED" {
        (
            "AWAITING_EXECUTOR_RECEIPT",
            Some("DB flag recorded without external KMS/HSM receipt and owner readability proof (Z100)".to_owned()),
        )
    } else {
        (
            kek_db_status,
            Some("data key rewrap has not been confirmed by external executor".to_owned()),
        )
    };
    let kek_view = HandoverStepView {
        step_name: "KEK_REWRAP".to_owned(),
        db_status: kek_db_status.to_owned(),
        effective_status: kek_effective.to_owned(),
        receipt_confirmed: kek_receipt_ok,
        external_receipt_required: true,
        attempt_count: kek_outbox.map_or(0, |s| s.attempt_count),
        detail: kek_detail,
    };

    let lic_outbox = find_step(&snap.outbox_steps, "DIRECT_AXLIC_ISSUE");
    let lic_db_status = lic_outbox.map_or("MISSING", |s| s.status.as_str());
    let grant_grace_mismatch = matches!(
        (snap.grace_until_secs, snap.grant_grace_secs),
        (Some(h), Some(g)) if h != g
    );
    let lic_term_verified = snap.grace_basis_status == GRACE_BASIS_GRANTED
        && !grant_grace_mismatch
        && snap.direct_axlic_id.is_some()
        && lic_db_status == "COMPLETED";
    let (lic_effective, lic_detail) = if snap.grace_basis_status == "SUSPENDED_NO_BASIS" {
        (
            "SUSPENDED_NO_BASIS",
            Some("subscription disabled before handover; GRACE_FULL write access not opened (Z102/E60)".to_owned()),
        )
    } else if snap.grace_basis_status == "HOLD_VERIFY_TERM" || grant_grace_mismatch {
        (
            "HOLD_VERIFY_TERM",
            Some(
                "grace boundary requires verification before issuing or trusting direct license"
                    .to_owned(),
            ),
        )
    } else if snap.direct_axlic_id.is_some() && lic_db_status != "COMPLETED" {
        (
            "NEEDS_RECONCILE",
            Some(
                "direct license document saved without matching outbox completion mark".to_owned(),
            ),
        )
    } else if lic_term_verified {
        ("CONFIRMED", None)
    } else {
        (
            lic_db_status,
            Some("direct license issuance pending".to_owned()),
        )
    };
    let lic_view = HandoverStepView {
        step_name: "DIRECT_AXLIC_ISSUE".to_owned(),
        db_status: lic_db_status.to_owned(),
        effective_status: lic_effective.to_owned(),
        receipt_confirmed: lic_term_verified,
        external_receipt_required: false,
        attempt_count: lic_outbox.map_or(0, |s| s.attempt_count),
        detail: lic_detail,
    };

    let mchd_confirmed = snap.mchd_task_status == "MCHD_REVOKED";
    let mchd_view = HandoverStepView {
        step_name: "MCHD_REVOKE".to_owned(),
        db_status: snap.mchd_task_status.clone(),
        effective_status: if mchd_confirmed {
            "CONFIRMED"
        } else {
            "AWAITING_EXTERNAL_CONFIRMATION"
        }
        .to_owned(),
        receipt_confirmed: mchd_confirmed,
        external_receipt_required: true,
        attempt_count: 0,
        detail: (!mchd_confirmed).then(|| {
            "external MChD revocation receipt has not been received yet (Z100)".to_owned()
        }),
    };

    let external_pending = !mchd_confirmed || !kek_receipt_ok;
    let legacy_status_note = (snap.status == "COMPLETED" && external_pending)
        .then(|| "COMPLETED_WITH_PENDING_EXTERNAL_STEPS".to_owned());

    let last_confirmed_step = if lic_term_verified {
        "DIRECT_AXLIC_ISSUE"
    } else if kek_receipt_ok {
        "KEK_REWRAP"
    } else if snap.kek_rewrapped {
        "KEK_REWRAP_FLAG_ONLY"
    } else if pod_confirmed {
        "POD_REVOKE"
    } else {
        "CP_INITIATED"
    };

    let next_safe_action = if snap.grace_basis_status == "HOLD_VERIFY_TERM" || grant_grace_mismatch
    {
        "CHECK_TERM"
    } else if snap.grace_basis_status == "SUSPENDED_NO_BASIS" {
        "CONTACT_SUPPORT"
    } else if !deps.has_axlic_issuer || !deps.has_snapshot_provider {
        if !lic_term_verified {
            "CONTACT_SUPPORT"
        } else if !kek_receipt_ok {
            "VERIFY_KEK_REWRAP_RECEIPT"
        } else if !mchd_confirmed {
            "WAIT_EXTERNAL_MCHD_RECEIPT"
        } else {
            "NO_ACTION"
        }
    } else if lic_effective == "NEEDS_RECONCILE" {
        "RECONCILE_DIRECT_LICENSE"
    } else if !pod_confirmed || (!lic_term_verified && !deps.paused) {
        "RESUME_UNFINISHED_STEP"
    } else if !kek_receipt_ok {
        "VERIFY_KEK_REWRAP_RECEIPT"
    } else if !mchd_confirmed {
        "WAIT_EXTERNAL_MCHD_RECEIPT"
    } else {
        "NO_ACTION"
    };

    let last_confirmed_operation = format!("{}:{last_confirmed_step}", snap.handover_id);

    HandoverStatusResponse {
        schema: HANDOVER_STATUS_SCHEMA.to_owned(),
        org_id: org_id.to_owned(),
        state: "HANDOVER_FOUND".to_owned(),
        active_engagement,
        handover: Some(HandoverProgressView {
            handover_id: snap.handover_id,
            idempotency_key: snap.idempotency_key,
            intent: snap.intent,
            partner_firm_id: snap.partner_firm_id,
            revoked_grant_id: snap.revoked_grant_id,
            old_engagement_epoch: snap.old_engagement_epoch,
            new_engagement_epoch: snap.new_engagement_epoch,
            status: snap.status,
            legacy_status_note,
            is_historical_only: snap.is_latest_history_lookup,
            pod_revoked: snap.pod_revoked,
            kek_rewrapped_flag: snap.kek_rewrapped,
            direct_axlic_id: snap.direct_axlic_id,
        }),
        command_receipt: receipt.map(map_receipt),
        steps: vec![pod_view, kek_view, lic_view, mchd_view],
        unavailable_steps,
        license_basis: Some(HandoverLicenseBasisView {
            grace_basis_status: snap.grace_basis_status,
            basis_started_at_secs: snap.basis_started_at_secs,
            grace_until_secs: snap.grace_until_secs,
            grant_grace_secs: snap.grant_grace_secs,
            paid_through_secs: snap.paid_through_secs,
            grant_grace_mismatch,
            direct_axlic_id: None,
            term_verified: lic_term_verified,
        }),
        mchd_revocation: Some(MchdRevocationView {
            task_id: snap.mchd_revoke_task_id,
            status: snap.mchd_task_status,
            external_confirmed: mchd_confirmed,
        }),
        external_pending,
        last_confirmed_step: Some(last_confirmed_step.to_owned()),
        last_confirmed_operation: Some(last_confirmed_operation),
        next_safe_action: next_safe_action.to_owned(),
        support_channel: deps.support_channel.clone(),
        service_notice,
        archive_access_separate: true,
        archive_path: ORG_ARCHIVE_PATH.to_owned(),
        checked_at_secs,
    }
}

fn map_receipt(r: HandoverCommandReceiptSummary) -> HandoverCommandReceiptView {
    HandoverCommandReceiptView {
        receipt_id: r.receipt_id,
        idempotency_key: r.idempotency_key,
        command_type: r.command_type,
        status: r.status,
        status_code: r.status_code,
    }
}

async fn handle_get_handover_status(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Path(client_org_id): Path<String>,
    Query(query): Query<HandoverStatusQuery>,
) -> Response<Body> {
    let flags = HandoverRuntimeFlags::from_env();
    let deps = HandoverDependencyHealth {
        paused: flags.paused,
        has_axlic_issuer: state.axlic_issuer.is_some(),
        has_snapshot_provider: state.partner_handover_snapshot_provider.is_some(),
        has_epoch_repo: state.partner_epoch_repo.is_some(),
        support_channel: flags.support_channel,
    };
    let cp = state
        .partner_handover_repo
        .as_deref()
        .map(|r| r as &dyn HandoverControlPlane);
    let reader = state
        .partner_handover_repo
        .as_deref()
        .map(|r| r as &dyn HandoverStatusReader);
    handle_handover_status_inner(
        &pctx,
        &client_org_id,
        &query,
        cp,
        reader,
        &deps,
        current_epoch_secs(&state),
    )
    .await
}

pub(crate) async fn handle_handover_status_inner(
    pctx: &PipelineRequestContext,
    client_org_id: &str,
    query: &HandoverStatusQuery,
    cp: Option<&dyn HandoverControlPlane>,
    reader: Option<&dyn HandoverStatusReader>,
    deps: &HandoverDependencyHealth,
    checked_at_secs: i64,
) -> Response<Body> {
    if pctx.tenant_ctx.actor_kind != ActorKind::Human {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "AI/service actors cannot inspect owner handover status",
            )
            .with_status(403),
        );
    }
    if client_org_id != pctx.tenant_ctx.org_id.as_str() {
        return jcs_problem_response(
            &PartnerError::HandoverRejected(format!(
                "cross-tenant handover status read forbidden: path org `{client_org_id}` != authenticated org `{}`",
                pctx.tenant_ctx.org_id
            ))
            .to_problem_details(),
        );
    }
    if pctx.partner_context.is_some() || pctx.partner_binding.is_some() {
        return jcs_problem_response(
            &PartnerError::HandoverRejected(
                "partner staff sessions cannot inspect client handover status; client Owner/CEO required"
                    .to_owned(),
            )
            .to_problem_details(),
        );
    }
    let is_owner_or_ceo = matches!(
        pctx.tenant_ctx.active_role_id.as_str(),
        "owner" | "builtin.owner" | "OWNER" | "CEO" | "OWNER_CEO"
    );
    if !is_owner_or_ceo {
        return jcs_problem_response(
            &PartnerError::HandoverRejected(
                "only verified Client Owner / CEO persona may inspect handover status".to_owned(),
            )
            .to_problem_details(),
        );
    }

    let (Some(handover_cp), Some(status_reader)) = (cp, reader) else {
        let (st, mut val) = unavailable_response(
            "aifina.partner.service_unavailable",
            "handover_repository",
            deps.support_channel.as_deref(),
            "partner handover repository not configured",
        );
        val["phase"] = json!("read_status");
        val["nextSafeAction"] = json!("CONTACT_SUPPORT");
        return json_problem(st, &val);
    };

    match handover_cp
        .verify_owner_and_eio(client_org_id, pctx.tenant_ctx.actor_id.as_str())
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return jcs_problem_response(
                &PartnerError::HandoverRejected(
                    "caller is not the authoritative Control Plane org owner with EGRUL-verified EIO"
                        .to_owned(),
                )
                .to_problem_details(),
            );
        }
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    }

    let active = match handover_cp.active_engagement_binding(client_org_id).await {
        Ok(a) => a,
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };
    let req_key = query
        .idempotency_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let req_hid = query
        .handover_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let explicit_lookup = req_key.is_some() || req_hid.is_some();

    let snapshot = match status_reader
        .read_status_snapshot(client_org_id, req_key, req_hid)
        .await
    {
        Ok(s) => s,
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };

    let mut extra_unavailable = Vec::new();
    let receipt = if let Some(ref snap) = snapshot {
        match status_reader
            .read_command_receipt(
                client_org_id,
                &snap.tenant_account_id,
                pctx.tenant_ctx.actor_id.as_str(),
                &snap.idempotency_key,
            )
            .await
        {
            Ok(r) => r,
            Err(e) => {
                extra_unavailable.push(UnavailableStepView {
                    step: "command_receipt".to_owned(),
                    reason_code: "aifina.partner.receipt_unavailable".to_owned(),
                    detail: e.to_problem_details().detail,
                });
                None
            }
        }
    } else {
        None
    };

    let direct_id_for_basis = snapshot.as_ref().and_then(|s| s.direct_axlic_id.clone());
    let ctx = HandoverStatusBuildCtx {
        deps,
        checked_at_secs,
        explicit_lookup,
    };
    let mut body = build_handover_status_response(
        client_org_id,
        active,
        snapshot,
        receipt,
        extra_unavailable,
        &ctx,
    );
    if let Some(ref mut basis) = body.license_basis {
        basis.direct_axlic_id = direct_id_for_basis;
    }

    let status = if explicit_lookup && body.state == "NOT_FOUND" {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::OK
    };
    jcs_json_response(status, &body, &[])
}
