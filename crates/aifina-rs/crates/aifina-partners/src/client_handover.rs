//! 1-Click Non-Blocking `Client Handover` Saga (`client_handover.rs`).
//!
//! - Owner / CEO (with verified EIO) can disconnect from an outsourcer firm at any time
//!   regardless of unpaid billing disputes (partner has zero veto/block capability).
//! - CP commit boundary atomically revokes `cp_partner_client_grant`, increments
//!   `engagement_epoch`, creates `MCHD_REVOKE_PENDING` task, and records durable handover
//!   + outbox. From that `COMMIT`, old mandates are immediately invalid.
//! - Resumable idempotent pod TX2 & external steps keyed by `(handover_id, engagement_epoch, step)`:
//!   1. Cascade-revoke `agt_autonomy_grants` (`issuer_engagement_id`) & in-flight confirmation tokens.
//!   2. Rewrap `KEK_org`.
//!   3. Issue direct `GRACE_FULL` (`14d full RW`) `.axlic` via P2.6 `AxlicIssuerService`.

use std::sync::Arc;

use aifina_core::PrefixedUlid;
use aifina_licensing::{
    AxlicIssueParams, AxlicIssuerService, InstanceContour, LeaseMode, TarifflerSignedSnapshotV1,
    TksSubmissionProvider,
};
use aifina_ports::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::PartnerError;

/// `GRACE_FULL` direct license duration (`14 days` in seconds).
pub const HANDOVER_GRACE_FULL_SECONDS: i64 = 14 * 86_400;

/// Request to initiate or resume a 1-click `Client Handover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoverRequest {
    /// Target client organization ID (`org_...`).
    pub org_id: String,
    /// Initiating owner/CEO actor ID (`usr_...`).
    pub actor_id: String,
    /// Verified EIO (`ЕИО` in EGRUL) confirmation flag.
    pub is_verified_eio: bool,
    /// Whether actor holds `Owner` or `CEO` role on the organization.
    pub is_owner_or_ceo: bool,
    /// Idempotency key for safe retries/resumption.
    pub idempotency_key: String,
    /// Current Unix timestamp in seconds.
    pub now_secs: i64,
}

/// Durable Control Plane handover state created at the CP commit boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DurableHandoverRecord {
    /// Durable handover ID (`hnd_...`).
    pub handover_id: String,
    /// Client organization ID (`org_...`).
    pub org_id: String,
    /// Tenant account ID (`acc_...`) owning the organization.
    pub tenant_account_id: String,
    /// Previous partner firm ID.
    pub partner_firm_id: String,
    /// Revoked `cp_partner_client_grant.id` (`issuer_engagement_id`).
    pub revoked_grant_id: String,
    /// Previous `engagement_epoch` before cut-off.
    pub old_engagement_epoch: i64,
    /// New monotonic `engagement_epoch` after cut-off.
    pub new_engagement_epoch: i64,
    /// Blocking owner task ID for MChD 003 revocation in FNS CPRR.
    pub mchd_revoke_task_id: String,
    /// Task status (`MCHD_REVOKE_PENDING`).
    pub mchd_task_status: String,
    /// Whether pod TX2 (`agt_autonomy_grants` + in-flight tokens) has been confirmed.
    pub pod_revoked: bool,
    /// Whether `KEK_org` rewrap has been confirmed.
    pub kek_rewrapped: bool,
    /// Issued direct `.axlic` envelope ID (if completed).
    pub direct_axlic_id: Option<String>,
    /// Handover lifecycle status (`INITIATED` | `COMPLETED`).
    pub status: String,
}

/// Final response returned to caller on handover completion or idempotent replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoverResult {
    /// Durable handover ID.
    pub handover_id: String,
    /// Client organization ID.
    pub org_id: String,
    /// Former partner firm ID.
    pub partner_firm_id: String,
    /// New monotonic `engagement_epoch`.
    pub new_engagement_epoch: i64,
    /// Blocking owner task ID (`MCHD_REVOKE_PENDING`).
    pub mchd_revoke_task_id: String,
    /// Task status (`MCHD_REVOKE_PENDING`).
    pub mchd_task_status: String,
    /// Direct `.axlic` license ID issued in `GRACE_FULL` (`14d full RW`).
    pub direct_axlic_id: String,
    /// Direct `.axlic` mode (`GRACE_FULL`).
    pub direct_axlic_mode: String,
    /// Grace period expiry (Unix seconds).
    pub grace_until_secs: i64,
    /// Whether `agt_autonomy_grants` and in-flight tokens were revoked in pod TX2.
    pub pod_revoked: bool,
    /// Whether `KEK_org` was rewrapped.
    pub kek_rewrapped: bool,
    /// Handover status (`COMPLETED`).
    pub status: String,
}

/// Outbound port for Control Plane + Data Plane handover persistence and KEK rewrap.
pub trait PartnerHandoverRepository: Send + Sync {
    /// Atomically serializes on engagement in CP, verifies owner, revokes `ACTIVE` grant,
    /// increments `engagement_epoch`, creates `MCHD_REVOKE_PENDING` task + durable handover
    /// + outbox. If an in-progress or completed handover already exists for the same
    ///   `(org_id, idempotency_key)` or after grant revocation, returns that durable record.
    fn initiate_cp_handover<'a>(
        &'a self,
        req: &'a HandoverRequest,
    ) -> BoxFuture<'a, Result<DurableHandoverRecord, PartnerError>>;

    /// Executes idempotent Data Plane TX2 step `(handover_id, new_engagement_epoch, "POD_REVOKE")`:
    /// cascade-revokes `agt_autonomy_grants` matching `issuer_engagement_id` and invalidates
    /// in-flight confirmation tokens carrying `engagement_epoch < new_engagement_epoch`.
    fn execute_pod_cutover<'a>(
        &'a self,
        record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>>;

    /// Executes idempotent `KEK_org` rewrap step `(handover_id, new_engagement_epoch, "KEK_REWRAP")`.
    fn rewrap_org_kek<'a>(
        &'a self,
        record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>>;

    /// Records the issued direct `.axlic` envelope and marks the handover `COMPLETED`.
    fn complete_handover<'a>(
        &'a self,
        handover_id: &'a str,
        direct_axlic_id: &'a str,
        signed_envelope_jcs: &'a str,
    ) -> BoxFuture<'a, Result<(), PartnerError>>;
}

/// Port providing the signed Tariffler snapshot for direct `.axlic` issuance during handover.
pub trait HandoverTarifflerSnapshotProvider: Send + Sync {
    /// Fetches or builds the signed Tariffler snapshot for `tenant_account_id` / `org_id`.
    fn snapshot_for_handover<'a>(
        &'a self,
        record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<TarifflerSignedSnapshotV1, PartnerError>>;
}

/// Application saga orchestrator for 1-click non-blocking `Client Handover`.
pub struct ClientHandoverSaga<
    R: PartnerHandoverRepository,
    S: HandoverTarifflerSnapshotProvider + ?Sized,
> {
    repo: Arc<R>,
    axlic_issuer: Arc<AxlicIssuerService>,
    snapshot_provider: Arc<S>,
}

impl<R: PartnerHandoverRepository, S: HandoverTarifflerSnapshotProvider + ?Sized>
    ClientHandoverSaga<R, S>
{
    /// Creates a new [`ClientHandoverSaga`] wired with real repository and P2.6 [`AxlicIssuerService`].
    #[must_use]
    pub fn new(
        repo: Arc<R>,
        axlic_issuer: Arc<AxlicIssuerService>,
        snapshot_provider: Arc<S>,
    ) -> Self {
        Self {
            repo,
            axlic_issuer,
            snapshot_provider,
        }
    }

    /// Executes or resumes a 1-click `Client Handover` from `Owner / CEO` with verified EIO.
    pub async fn execute(&self, req: &HandoverRequest) -> Result<HandoverResult, PartnerError> {
        if !req.is_owner_or_ceo {
            return Err(PartnerError::HandoverRejected(
                "only organization Owner / CEO may initiate Client Handover".to_owned(),
            ));
        }
        if !req.is_verified_eio {
            return Err(PartnerError::HandoverRejected(
                "Client Handover requires verified EIO (EGRUL) authority".to_owned(),
            ));
        }
        if req.idempotency_key.trim().is_empty() {
            return Err(PartnerError::HandoverRejected(
                "idempotency_key must not be empty".to_owned(),
            ));
        }

        // Step 1: CP atomic commit boundary (revokes grant, bumps engagement_epoch, creates MCHD_REVOKE_PENDING).
        let record = self.repo.initiate_cp_handover(req).await?;

        // Step 2: Idempotent pod TX2 cutover (agt_autonomy_grants + in-flight tokens).
        if !record.pod_revoked {
            self.repo.execute_pod_cutover(&record).await?;
        }

        // Step 3: Idempotent KEK_org rewrap.
        if !record.kek_rewrapped {
            self.repo.rewrap_org_kek(&record).await?;
        }

        // Step 4: Issue direct `.axlic` in GRACE_FULL (14d full RW) via P2.6 AxlicIssuerService
        // (or return existing direct_axlic_id on replay).
        let grace_until_secs = req.now_secs.saturating_add(HANDOVER_GRACE_FULL_SECONDS);
        let direct_axlic_id = if let Some(existing_id) = record.direct_axlic_id.clone() {
            existing_id
        } else {
            let snapshot = self
                .snapshot_provider
                .snapshot_for_handover(&record)
                .await?;
            let envelope_id = PrefixedUlid::generate("lic")
                .map_err(|e| PartnerError::Backend(format!("ULID generation failed: {e}")))?
                .as_str()
                .to_owned();
            let issued_at = format_unix_rfc3339(req.now_secs)?;
            let expires_at = format_unix_rfc3339(grace_until_secs)?;
            let params = AxlicIssueParams {
                envelope_id: envelope_id.clone(),
                previous_envelope_seq: record.old_engagement_epoch.max(0),
                issued_at,
                contour: InstanceContour::SmbTeam,
                instance_id: None,
                lease_mode: LeaseMode::MonthlyCloudSlice,
                expires_at: Some(expires_at.clone()),
                paid_through_period: None,
                grace_days: 14,
                warn_before_days: 7,
                monotonic_clock_anchor_epoch_sec: req.now_secs,
                hw_binding: None,
                channels: vec!["stable".to_owned()],
                updates_until: expires_at,
                law_watch_deltas_enabled: true,
                tks_submission_provider: TksSubmissionProvider::OfflineXmlPdf417Only,
                tks_submission_orgs_quota: 1,
            };
            let verified = self
                .axlic_issuer
                .compile_and_sign(&snapshot, &params)
                .map_err(|p| {
                    PartnerError::Backend(format!(
                        "AxlicIssuerService GRACE_FULL failed: {} ({})",
                        p.code, p.detail
                    ))
                })?;
            let envelope_jcs = aifina_core::canonicalize_jcs_string(&verified.envelope)
                .map_err(|e| PartnerError::Backend(format!("axlic JCS failed: {e}")))?;
            self.repo
                .complete_handover(&record.handover_id, &envelope_id, &envelope_jcs)
                .await?;
            envelope_id
        };

        Ok(HandoverResult {
            handover_id: record.handover_id,
            org_id: record.org_id,
            partner_firm_id: record.partner_firm_id,
            new_engagement_epoch: record.new_engagement_epoch,
            mchd_revoke_task_id: record.mchd_revoke_task_id,
            mchd_task_status: record.mchd_task_status,
            direct_axlic_id,
            direct_axlic_mode: "GRACE_FULL".to_owned(),
            grace_until_secs,
            pod_revoked: true,
            kek_rewrapped: true,
            status: "COMPLETED".to_owned(),
        })
    }
}

fn format_unix_rfc3339(secs: i64) -> Result<String, PartnerError> {
    let ts = jiff::Timestamp::from_second(secs)
        .map_err(|e| PartnerError::Backend(format!("invalid unix timestamp {secs}: {e}")))?;
    Ok(ts.to_string())
}
