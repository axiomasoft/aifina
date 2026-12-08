//! Deterministic `AffinityAllocator` (`Partner Affinity`, `Holding Affinity`,
//! 4 auto-evacuation triggers, and atomic Control Plane placement reservation).

mod allocation_tx;
pub use allocation_tx::allocate_and_persist_placement;

use blake3::Hasher;
use sqlx::{PgPool, Row};

use crate::control_plane::tenant_pod_repo::{
    PodCatalogEntry, PodStatus, PodTierKind, TenantPlacementRecord,
};
use crate::pool_factory::PgStoreError;

/// Maximum organizations allowed on a single `SHARED_POD` (`ADR-009`).
pub const SHARED_POD_MAX_ORGS_CAP: i32 = 4_000;
/// Maximum approximate journal lines allowed on a single `SHARED_POD` (`ADR-009`).
pub const SHARED_POD_MAX_LINES_CAP: i64 = 150_000_000;

/// Auto-evacuation threshold: `>= 5_000_000` journal lines.
pub const EVAC_FIN_LINES_THRESHOLD: i64 = 5_000_000;
/// Auto-evacuation threshold: `>= 15 GiB` (`16_106_127_360` bytes).
pub const EVAC_STORAGE_BYTES_THRESHOLD: i64 = 16_106_127_360;
/// Auto-evacuation threshold: sustained write TPS over 15m `> 30`.
pub const EVAC_SUSTAINED_TPS_THRESHOLD: u32 = 30;

/// Commercial account tier (`cp_tenant_account.tier_plan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TierPlan {
    /// Entry tier (`SHARED_POD`).
    Start,
    /// Standard tier (`SHARED_POD`).
    Standard,
    /// Dedicated DB tier.
    Pro,
    /// Holding Dedicated DB tier (`Holding Affinity`).
    Holding,
    /// Enterprise Dedicated DB tier.
    Enterprise,
}

impl TierPlan {
    /// Parses SQL `tier_plan` string.
    pub fn from_sql_str(s: &str) -> Result<Self, PgStoreError> {
        match s {
            "START" => Ok(Self::Start),
            "STANDARD" => Ok(Self::Standard),
            "PRO" => Ok(Self::Pro),
            "HOLDING" => Ok(Self::Holding),
            "ENTERPRISE" => Ok(Self::Enterprise),
            other => Err(PgStoreError::Backend(format!(
                "unknown tier_plan `{other}`"
            ))),
        }
    }

    /// Returns `true` if this tier mandates a `DEDICATED_DB`.
    #[must_use]
    pub const fn requires_dedicated_db(self) -> bool {
        matches!(self, Self::Pro | Self::Holding | Self::Enterprise)
    }
}

/// Metrics inspected by the `Shared Pod -> Dedicated DB` evacuation detector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgMetrics {
    /// Approximate financial journal lines for this organization.
    pub approx_fin_lines: i64,
    /// Approximate storage bytes for this organization.
    pub approx_storage_bytes: i64,
    /// Sustained write transactions per second over 15 minutes.
    pub sustained_write_tps_15m: u32,
    /// Current commercial tier.
    pub tier_plan: TierPlan,
}

/// Reason why an organization on a Shared Pod must evacuate up to a Dedicated DB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvacuationTrigger {
    /// `approx_fin_lines >= 5_000_000`.
    JournalLinesThreshold,
    /// `approx_storage_bytes >= 16_106_127_360` (`15 GiB`).
    StorageBytesThreshold,
    /// `sustained_write_tps_15m > 30`.
    SustainedWriteTpsThreshold,
    /// Account tier upgraded to `PRO`, `HOLDING`, or `ENTERPRISE`.
    TierPlanUpgrade,
}

/// Input to deterministic pod selection (`AffinityAllocator::plan_placement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementAllocationRequest {
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Owning L1 tenant account (`ten_...`).
    pub tenant_account_id: String,
    /// Account tier plan.
    pub tier_plan: TierPlan,
    /// Optional holding colocation hex key (`aifina_acc_<hex>`).
    pub holding_affinity_hex: Option<String>,
    /// Optional servicing partner firm ID (`prt_...` / `frm_...`).
    pub partner_firm_id: Option<String>,
    /// Optional explicit partner affinity bucket (`0..=1023`).
    pub partner_affinity_bucket: Option<i32>,
    /// Existing pod already assigned to another org in the same L1 holding.
    pub existing_holding_pod_id: Option<String>,
    /// Existing pods already hosting Shared clients of the same L0 partner firm.
    pub existing_partner_pod_ids: Vec<String>,
}

/// Planned pod placement decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementDecision {
    /// Selected `pod_id`.
    pub pod_id: String,
    /// Target database name.
    pub db_name: String,
    /// Tier of selected pod.
    pub tier_kind: PodTierKind,
    /// Assigned affinity bucket (`0..=1023`).
    pub affinity_bucket: i32,
}

/// Pure deterministic placement & evacuation evaluator (`ADR-009`).
pub struct AffinityAllocator;

impl AffinityAllocator {
    /// Evaluates the 4 evacuation triggers (`Shared Pod -> Dedicated DB`).
    #[must_use]
    pub const fn evaluate_evacuation_need(metrics: &OrgMetrics) -> Option<EvacuationTrigger> {
        if metrics.approx_fin_lines >= EVAC_FIN_LINES_THRESHOLD {
            return Some(EvacuationTrigger::JournalLinesThreshold);
        }
        if metrics.approx_storage_bytes >= EVAC_STORAGE_BYTES_THRESHOLD {
            return Some(EvacuationTrigger::StorageBytesThreshold);
        }
        if metrics.sustained_write_tps_15m > EVAC_SUSTAINED_TPS_THRESHOLD {
            return Some(EvacuationTrigger::SustainedWriteTpsThreshold);
        }
        if metrics.tier_plan.requires_dedicated_db() {
            return Some(EvacuationTrigger::TierPlanUpgrade);
        }
        None
    }

    /// Computes a deterministic `0..=1023` affinity bucket from an arbitrary key.
    #[must_use]
    pub fn bucket_for_key(key: &str) -> i32 {
        let mut h = Hasher::new();
        h.update(key.as_bytes());
        let digest = h.finalize();
        let bytes = digest.as_bytes();
        let val = u16::from_be_bytes([bytes[0], bytes[1]]) & 0x03FF;
        i32::from(val)
    }

    /// Deterministically selects a target pod from `pods` honoring `Holding Affinity`,
    /// `Partner Affinity`, and both Shared Pod capacity caps (`<= 4000` orgs, `< 150M` lines).
    pub fn plan_placement(
        req: &PlacementAllocationRequest,
        pods: &[PodCatalogEntry],
    ) -> Result<PlacementDecision, PgStoreError> {
        // 1. Holding Affinity: PRO/HOLDING/ENTERPRISE OR holding_affinity_hex present
        if req.tier_plan.requires_dedicated_db() || req.holding_affinity_hex.is_some() {
            // 1a. Existing holding pod: colocate all orgs (including VIRTUAL_ELIMINATION) on it.
            if let Some(existing_id) = &req.existing_holding_pod_id
                && let Some(pod) = pods
                    .iter()
                    .find(|p| p.pod_id == *existing_id && p.tier_kind == PodTierKind::DedicatedDb)
            {
                return Ok(PlacementDecision {
                    pod_id: pod.pod_id.clone(),
                    db_name: pod.pod_id.clone(),
                    tier_kind: PodTierKind::DedicatedDb,
                    affinity_bucket: Self::bucket_for_key(&req.tenant_account_id),
                });
            }

            // 1b. Explicit holding_affinity_hex -> exact `aifina_acc_<hex>` dedicated DB.
            if let Some(hex) = &req.holding_affinity_hex {
                let target_id = format!("aifina_acc_{hex}");
                if let Some(pod) = pods.iter().find(|p| {
                    p.pod_id == target_id
                        && p.tier_kind == PodTierKind::DedicatedDb
                        && p.status == PodStatus::OnlineAccepting
                }) {
                    return Ok(PlacementDecision {
                        pod_id: pod.pod_id.clone(),
                        db_name: pod.pod_id.clone(),
                        tier_kind: PodTierKind::DedicatedDb,
                        affinity_bucket: Self::bucket_for_key(&req.tenant_account_id),
                    });
                }
                return Err(PgStoreError::Backend(format!(
                    "no ONLINE_ACCEPTING DEDICATED_DB `{target_id}` available for holding `{}`",
                    req.tenant_account_id
                )));
            }

            // 1c. New PRO/HOLDING/ENTERPRISE account without explicit holding_affinity_hex:
            //     MUST receive an unassigned empty DedicatedDb (`active_orgs_count == 0`),
            //     NEVER sharing a DedicatedDb already hosting another tenant account!
            let mut empty_dedicated: Vec<&PodCatalogEntry> = pods
                .iter()
                .filter(|p| {
                    p.tier_kind == PodTierKind::DedicatedDb
                        && p.status == PodStatus::OnlineAccepting
                        && p.active_orgs_count == 0
                })
                .collect();
            empty_dedicated.sort_by(|a, b| a.pod_id.cmp(&b.pod_id));

            if let Some(pod) = if empty_dedicated.is_empty() {
                None
            } else {
                let idx = usize::try_from(Self::bucket_for_key(&req.tenant_account_id).max(0))
                    .unwrap_or(0)
                    % empty_dedicated.len();
                Some(empty_dedicated[idx])
            } {
                return Ok(PlacementDecision {
                    pod_id: pod.pod_id.clone(),
                    db_name: pod.pod_id.clone(),
                    tier_kind: PodTierKind::DedicatedDb,
                    affinity_bucket: Self::bucket_for_key(&req.tenant_account_id),
                });
            }

            return Err(PgStoreError::Backend(format!(
                "no unassigned ONLINE_ACCEPTING DEDICATED_DB pod available for holding `{}`",
                req.tenant_account_id
            )));
        }

        // 2. Shared Pod eligibility: ONLINE_ACCEPTING, active_orgs_count < min(cap, 4000), lines < 150M
        let mut eligible: Vec<&PodCatalogEntry> = pods
            .iter()
            .filter(|p| {
                p.tier_kind == PodTierKind::SharedPod
                    && p.status == PodStatus::OnlineAccepting
                    && p.active_orgs_count < p.capacity_max_orgs.min(SHARED_POD_MAX_ORGS_CAP)
                    && p.approx_journal_lines < SHARED_POD_MAX_LINES_CAP
            })
            .collect();
        eligible.sort_by(|a, b| a.pod_id.cmp(&b.pod_id));

        if eligible.is_empty() {
            return Err(PgStoreError::Backend(
                "no ONLINE_ACCEPTING SHARED_POD with available capacity".to_owned(),
            ));
        }

        let bucket = req.partner_affinity_bucket.unwrap_or_else(|| {
            req.partner_firm_id.as_deref().map_or_else(
                || Self::bucket_for_key(&req.tenant_account_id),
                Self::bucket_for_key,
            )
        });

        // 3. Partner Affinity: strictly colocate shared clients of one L0 partner in 1-2 pods.
        if req.partner_firm_id.is_some() {
            let mut distinct_existing: Vec<&str> = Vec::new();
            for partner_pod in &req.existing_partner_pod_ids {
                let is_non_shared = pods
                    .iter()
                    .find(|p| p.pod_id == *partner_pod)
                    .is_some_and(|p| p.tier_kind != PodTierKind::SharedPod);
                if !is_non_shared && !distinct_existing.contains(&partner_pod.as_str()) {
                    distinct_existing.push(partner_pod.as_str());
                }
            }

            for partner_pod in &distinct_existing {
                if let Some(pod) = eligible.iter().find(|p| p.pod_id == *partner_pod) {
                    return Ok(PlacementDecision {
                        pod_id: pod.pod_id.clone(),
                        db_name: pod.pod_id.clone(),
                        tier_kind: PodTierKind::SharedPod,
                        affinity_bucket: bucket.clamp(0, 1023),
                    });
                }
            }

            // Hard §3.4 invariant: a partner firm MUST NOT fan out beyond 2 SHARED_PODs!
            if distinct_existing.len() >= 2 {
                return Err(PgStoreError::Backend(format!(
                    "partner firm already spans {} SHARED_PODs at capacity (hard Partner Affinity cap is 2)",
                    distinct_existing.len()
                )));
            }

            let idx = usize::try_from(bucket.max(0)).unwrap_or(0) % eligible.len();
            let chosen = eligible[idx];
            return Ok(PlacementDecision {
                pod_id: chosen.pod_id.clone(),
                db_name: chosen.pod_id.clone(),
                tier_kind: PodTierKind::SharedPod,
                affinity_bucket: bucket.clamp(0, 1023),
            });
        }

        // 4. Standard tenant without partner: deterministic least-loaded / bucket tie-break
        eligible.sort_by(|a, b| {
            a.active_orgs_count
                .cmp(&b.active_orgs_count)
                .then_with(|| a.pod_id.cmp(&b.pod_id))
        });
        let chosen = eligible[0];
        Ok(PlacementDecision {
            pod_id: chosen.pod_id.clone(),
            db_name: chosen.pod_id.clone(),
            tier_kind: PodTierKind::SharedPod,
            affinity_bucket: bucket.clamp(0, 1023),
        })
    }
}
