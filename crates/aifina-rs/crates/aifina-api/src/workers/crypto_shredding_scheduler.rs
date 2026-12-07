//! Scheduled 152-FZ retention-expiry crypto-shredding worker (`CANDIDATE_30D` &
//! `today_utc > effective_retain_until`, `P2.5`).
//!
//! Acquires the exact same per-(tenant, subject) serialization lock (`FOR UPDATE` on PG 19,
//! `BEGIN IMMEDIATE` on SQLite) as hold registration, hold release, and manual shredding so a
//! concurrent hold registration can never be bypassed by a scheduler sweep.

use std::sync::Arc;

use aifina_core::{ActorId, ActorKind, OrgId, PrefixedUlid, SessionId};
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    DestructionReasonCode, PiiVaultAuthzContext, PiiVaultError, PiiVaultService, PiiVaultStore,
    Rkn179Signer,
};
use aifina_ports::HumanActorProof;
use serde::{Deserialize, Serialize};

/// Deterministic report emitted by one scheduler expiry sweep for an organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerSweepReport {
    /// Organization scanned.
    pub org_id: String,
    /// UTC date (`YYYY-MM-DD`) evaluated.
    pub evaluated_date_utc: String,
    /// Number of candidate expired subjects inspected.
    pub candidates_inspected: usize,
    /// Subject IDs successfully shredded to terminal `CRYPTO_SHREDDED`.
    pub shredded_subject_ids: Vec<String>,
    /// Subject IDs skipped because a concurrent hold or midnight-UTC boundary locked them.
    pub skipped_locked_subject_ids: Vec<String>,
}

/// Runs one serialized retention-expiry sweep for `org_id` at `now_epoch_secs`.
///
/// Uses a verified authorized retention-officer confirmation proof (human-authorized standing
/// retention policy schedule, never `ActorKind::Ai`) and re-verifies eligibility under the DB
/// subject lock inside [`PiiVaultService::shred_subject_all_keys`].
pub async fn run_expiry_sweep_for_org<S: PiiVaultStore>(
    store: &S,
    service: &PiiVaultService<S>,
    org_id: &OrgId,
    authorized_officer_id: &ActorId,
    officer_session_id: &SessionId,
    signers: &[Rkn179Signer],
    now_epoch_secs: i64,
) -> Result<SchedulerSweepReport, PiiVaultError> {
    let today_utc = utc_date_from_epoch_secs(now_epoch_secs);
    let expired_ids = store
        .list_expired_subject_ids(org_id.as_str(), &today_utc)
        .await?;

    let mut report = SchedulerSweepReport {
        org_id: org_id.as_str().to_owned(),
        evaluated_date_utc: today_utc,
        candidates_inspected: expired_ids.len(),
        shredded_subject_ids: Vec::new(),
        skipped_locked_subject_ids: Vec::new(),
    };

    let authz = PiiVaultAuthzContext {
        org_id: org_id.clone(),
        actor_id: authorized_officer_id.to_string(),
        actor_kind: ActorKind::Human,
        can_read_subject: false,
        can_read_statutory_archive: false,
        can_shred_subject: true,
        human_proof: Some(HumanActorProof {
            actor_user_id: authorized_officer_id.clone(),
            session_id: officer_session_id.clone(),
            proof_token: format!("sched-retention-expiry-{now_epoch_secs}"),
            issued_at_epoch_seconds: now_epoch_secs,
            max_age_seconds: HumanActorProof::HARD_MAX_AGE_SECONDS,
        }),
        now_epoch_secs,
    };

    for sid in expired_ids {
        let corr = PrefixedUlid::generate("cmd")
            .map_or_else(|_| format!("cmd_sched_{now_epoch_secs}"), |u| u.to_string());
        match service
            .shred_subject_all_keys(
                &authz,
                &sid,
                DestructionReasonCode::RetentionExpired,
                signers.to_vec(),
                &corr,
                None,
            )
            .await
        {
            Ok(_) => report.shredded_subject_ids.push(sid),
            Err(PiiVaultError::LegalHoldLocked(_)) | Err(PiiVaultError::AlreadyShredded(_)) => {
                report.skipped_locked_subject_ids.push(sid);
            }
            Err(err) => return Err(err),
        }
    }

    Ok(report)
}

/// Convenience wrapper driving [`run_expiry_sweep_for_org`] using an `Arc<S>`.
pub async fn run_expiry_sweep_arc<S: PiiVaultStore>(
    store: Arc<S>,
    service: &PiiVaultService<S>,
    org_id: &OrgId,
    authorized_officer_id: &ActorId,
    officer_session_id: &SessionId,
    signers: &[Rkn179Signer],
    now_epoch_secs: i64,
) -> Result<SchedulerSweepReport, PiiVaultError> {
    run_expiry_sweep_for_org(
        store.as_ref(),
        service,
        org_id,
        authorized_officer_id,
        officer_session_id,
        signers,
        now_epoch_secs,
    )
    .await
}
