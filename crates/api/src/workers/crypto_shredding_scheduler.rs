//! Scheduled 152-FZ retention-expiry crypto-shredding worker (`CANDIDATE_30D` &
//! `today_utc > effective_retain_until`, `P2.5`).
//! Acquires the per-(tenant, subject) lock, requires an officer-signed
//! [`ScheduledRetentionMandate`] (never fabricates `HumanActorProof`), and runs as
//! `ActorKind::Service` inside `aifina-server`.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    DestructionOutcome, PiiVaultError, PiiVaultService, PiiVaultStore, Rkn179Signer,
    Ru152FzProfile, ScheduledRetentionMandate,
};
use aifina_store_pg::with_pg_custody_context;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::pii_vault_runtime::ResolvedPiiVaultStore;
use crate::router::ApiState;

/// Default periodic sweep interval for the live `aifina-server` retention-expiry worker.
pub const DEFAULT_SCHEDULER_SWEEP_INTERVAL: Duration = Duration::from_secs(300);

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

/// Runs one serialized retention-expiry sweep for `mandate.org_id` at `now_epoch_secs`.
pub async fn run_expiry_sweep_for_org<S: PiiVaultStore<Ru152FzProfile>>(
    store: &S,
    service: &PiiVaultService<S>,
    mandate: &ScheduledRetentionMandate,
    officer_verifying_key: &VerifyingKey,
    signers: &[Rkn179Signer],
    now_epoch_secs: i64,
) -> Result<(SchedulerSweepReport, Vec<DestructionOutcome>), PiiVaultError> {
    mandate.verify(&mandate.org_id, officer_verifying_key, now_epoch_secs)?;
    let today_utc = utc_date_from_epoch_secs(now_epoch_secs);
    let expired_ids = store
        .list_expired_subject_ids(mandate.org_id.as_str(), &today_utc)
        .await?;

    let mut report = SchedulerSweepReport {
        org_id: mandate.org_id.as_str().to_owned(),
        evaluated_date_utc: today_utc,
        candidates_inspected: expired_ids.len(),
        shredded_subject_ids: Vec::new(),
        skipped_locked_subject_ids: Vec::new(),
    };
    let mut outcomes = Vec::new();

    for sid in expired_ids {
        let corr =
            PrefixedUlid::generate("cmd").map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        match service
            .shred_expired_subject_by_schedule(
                mandate,
                officer_verifying_key,
                &sid,
                signers.to_vec(),
                corr.as_str(),
                now_epoch_secs,
            )
            .await
        {
            Ok(outcome) => {
                report.shredded_subject_ids.push(sid);
                outcomes.push(outcome);
            }
            Err(PiiVaultError::LegalHoldLocked(_)) | Err(PiiVaultError::AlreadyShredded(_)) => {
                report.skipped_locked_subject_ids.push(sid);
            }
            Err(err) => return Err(err),
        }
    }

    Ok((report, outcomes))
}

/// Executes one scheduler tick across organizations with a registered [`ScheduledRetentionMandate`].
pub async fn run_scheduled_expiry_tick(
    state: &ApiState,
    now_epoch_secs: i64,
) -> Result<Vec<SchedulerSweepReport>, PiiVaultError> {
    let mandates = state.pii_vault.registered_mandates();
    let mut reports = Vec::with_capacity(mandates.len());

    for mandate in mandates {
        let officer = state
            .pii_vault
            .resolve_responsible_signer(mandate.authorized_by_officer_id.as_str())?;
        let officer_vk = officer.verifying_key();
        // Verify cryptographic signature fail-closed; skip naturally expired/not-yet-active
        // mandates with a warning so one expired org mandate cannot starve other orgs' sweeps.
        mandate.verify_signature(&mandate.org_id, &officer_vk)?;
        if now_epoch_secs < mandate.valid_from_secs || now_epoch_secs > mandate.valid_until_secs {
            tracing::warn!(
                org_id = %mandate.org_id,
                mandate_id = %mandate.mandate_id,
                "skipping scheduled retention mandate outside validity window"
            );
            continue;
        }
        let signers = vec![officer.to_rkn179_signer()];
        let tenant_id = if let Some(ref router) = state.placement_router {
            match router
                .lookup_tenant_id_for_org(mandate.org_id.as_str())
                .await
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?
            {
                Some(raw_tid) => TenantId::parse(&raw_tid).map_err(|e| {
                    PiiVaultError::Storage(format!(
                        "invalid CP tenant_account_id '{raw_tid}' for org '{}': {e}",
                        mandate.org_id
                    ))
                })?,
                None => state.default_tenant_id.clone(),
            }
        } else {
            state.default_tenant_id.clone()
        };
        let service_ctx = TenantCtx {
            tenant_id,
            org_id: mandate.org_id.clone(),
            actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
            actor_kind: ActorKind::Service,
            session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
            active_role_id: "sys.worker".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };

        // Append & fsync to external WORM history before Phase 4 DB commit.
        let (report, _outcomes) = with_pg_custody_context(service_ctx.clone(), false, async {
            match state.pii_vault.store_for_ctx(&service_ctx)? {
                ResolvedPiiVaultStore::Sqlite(s) => {
                    let svc = state.pii_vault.service_for_signer(
                        Arc::clone(&s),
                        Arc::clone(&state.custody),
                        officer.signing_key,
                    )?;
                    run_expiry_sweep_for_org(
                        s.as_ref(),
                        &svc,
                        &mandate,
                        &officer_vk,
                        &signers,
                        now_epoch_secs,
                    )
                    .await
                }
                ResolvedPiiVaultStore::Pg(p) => {
                    let svc = state.pii_vault.service_for_signer(
                        Arc::clone(&p),
                        Arc::clone(&state.custody),
                        officer.signing_key,
                    )?;
                    run_expiry_sweep_for_org(
                        p.as_ref(),
                        &svc,
                        &mandate,
                        &officer_vk,
                        &signers,
                        now_epoch_secs,
                    )
                    .await
                }
            }
        })
        .await?;

        reports.push(report);
    }

    Ok(reports)
}

/// Spawns the production background retention-expiry scheduler loop tied to `shutdown` (`Major 6`).
pub fn spawn_crypto_shredding_scheduler(
    state: Arc<ApiState>,
    shutdown: CancellationToken,
    sweep_interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(sweep_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick so startup does not block before readiness settles,
        // then sweep periodically until `shutdown` cancels.
        ticker.tick().await;
        loop {
            tokio::select! {
                () = shutdown.cancelled() => {
                    tracing::info!("crypto_shredding_scheduler received shutdown cancellation");
                    break;
                }
                _ = ticker.tick() => {
                    let now_secs = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
                    match run_scheduled_expiry_tick(state.as_ref(), now_secs).await {
                        Ok(reports) => {
                            for rep in reports {
                                if rep.candidates_inspected > 0 {
                                    tracing::info!(
                                        org_id = %rep.org_id,
                                        shredded = rep.shredded_subject_ids.len(),
                                        skipped_locked = rep.skipped_locked_subject_ids.len(),
                                        "crypto_shredding_scheduler sweep completed"
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            tracing::error!(code = %err.to_problem_details().code, "crypto_shredding_scheduler sweep failed");
                        }
                    }
                }
            }
        }
    })
}
