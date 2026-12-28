//! Repositories for `aifina_cp.cp_tenant_account`, `cp_pod_catalog`, and `cp_tenant_placement`.

use sqlx::{PgPool, Row};

use crate::pool_factory::PgStoreError;

/// Pod tier (`SHARED_POD` vs `DEDICATED_DB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PodTierKind {
    /// Tier 1 multi-tenant pod (`<= 4000` orgs, `<= 150M` lines, `FORCE RLS`).
    SharedPod,
    /// Tier 2 isolated database (`aifina_acc_<hex>`).
    DedicatedDb,
}

impl PodTierKind {
    /// Canonical SQL enum string.
    #[must_use]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::SharedPod => "SHARED_POD",
            Self::DedicatedDb => "DEDICATED_DB",
        }
    }

    /// Parses SQL `tier_kind` value.
    pub fn from_sql_str(s: &str) -> Result<Self, PgStoreError> {
        match s {
            "SHARED_POD" => Ok(Self::SharedPod),
            "DEDICATED_DB" => Ok(Self::DedicatedDb),
            other => Err(PgStoreError::Backend(format!(
                "unknown cp_pod_catalog.tier_kind `{other}`"
            ))),
        }
    }
}

/// Pod operational status (`cp_pod_catalog.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PodStatus {
    /// Accepting new organization placements.
    OnlineAccepting,
    /// Online for existing orgs, draining / closed for new placements.
    OnlineDraining,
    /// Offline for maintenance.
    Maintenance,
    /// Decommissioned.
    Decommissioned,
}

impl PodStatus {
    /// Canonical SQL enum string.
    #[must_use]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::OnlineAccepting => "ONLINE_ACCEPTING",
            Self::OnlineDraining => "ONLINE_DRAINING",
            Self::Maintenance => "MAINTENANCE",
            Self::Decommissioned => "DECOMMISSIONED",
        }
    }

    /// Parses SQL `status` value.
    pub fn from_sql_str(s: &str) -> Result<Self, PgStoreError> {
        match s {
            "ONLINE_ACCEPTING" => Ok(Self::OnlineAccepting),
            "ONLINE_DRAINING" => Ok(Self::OnlineDraining),
            "MAINTENANCE" => Ok(Self::Maintenance),
            "DECOMMISSIONED" => Ok(Self::Decommissioned),
            other => Err(PgStoreError::Backend(format!(
                "unknown cp_pod_catalog.status `{other}`"
            ))),
        }
    }
}

/// L1 Tenant Account record (`aifina_cp.cp_tenant_account`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantAccountRecord {
    /// `ten_...` prefixed ULID.
    pub id: String,
    /// Unalienable owner identity.
    pub owner_identity_id: String,
    /// Optional Sibling global UUID.
    pub external_flex_account_uuid: Option<String>,
    /// Display name.
    pub display_name: String,
    /// Commercial tier (`START`, `STANDARD`, `PRO`, `HOLDING`, `ENTERPRISE`).
    pub tier_plan: String,
    /// Optional holding colocation hex key (`aifina_acc_<hex>`).
    pub holding_affinity_hex: Option<String>,
}

/// Pod catalog record (`aifina_cp.cp_pod_catalog`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodCatalogEntry {
    /// Pod identifier (`aifina_pod_0001` or `aifina_acc_<hex>`).
    pub pod_id: String,
    /// Tier kind.
    pub tier_kind: PodTierKind,
    /// Region code.
    pub region_code: String,
    /// Odyssey RW endpoint (`postgres://...`).
    pub odyssey_rw_endpoint: String,
    /// Odyssey RO endpoint (`postgres://...`).
    pub odyssey_ro_endpoint: String,
    /// Direct `:5432` migrator secret/DSN ref.
    pub direct_pg_migrator_dsn_ref: String,
    /// Maximum organizations allowed on pod.
    pub capacity_max_orgs: i32,
    /// Currently active organizations on pod.
    pub active_orgs_count: i32,
    /// Approximate financial journal lines on pod.
    pub approx_journal_lines: i64,
    /// Pod status.
    pub status: PodStatus,
}

/// Persisted organization placement record (`aifina_cp.cp_tenant_placement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantPlacementRecord {
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Owning tenant account (`ten_...`).
    pub tenant_account_id: String,
    /// Assigned pod ID.
    pub pod_id: String,
    /// Target database name.
    pub db_name: String,
    /// Bucket `0..=1023`.
    pub affinity_bucket: i32,
    /// Deterministic quota rank (`>= 1`).
    pub quota_rank: i32,
    /// Monotonic placement epoch (`>= 1`).
    pub placement_epoch: i64,
    /// Freeze state (`ACTIVE`, `MIGRATING_FENCED`, `EVACUATED`, `ARCHIVED`).
    pub freeze_state: String,
    /// Odyssey RW endpoint joined from `cp_pod_catalog`.
    pub odyssey_rw_endpoint: String,
    /// Odyssey RO endpoint joined from `cp_pod_catalog`.
    pub odyssey_ro_endpoint: String,
    /// Pod tier joined from `cp_pod_catalog`.
    pub tier_kind: PodTierKind,
}

/// Live `aifina_cp.cp_partner_client_grant` row queried by L0 gateways.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpPartnerClientGrantRow {
    /// Partner firm ID (`prt_...`).
    pub partner_firm_id: String,
    /// Client organization ID (`org_...`).
    pub org_id: String,
    /// Active FNS CPRR MChD 003 registry GUID (`NULL` -> denied on L0 egress).
    pub mchd_registry_guid: Option<String>,
    /// Grant lifecycle status (`ACTIVE`, `TERMINATED_BY_CLIENT_HANDOVER`, `TERMINATED_BY_PARTNER`).
    pub status: String,
    /// Monotonic handover engagement epoch (`>= 1`).
    pub engagement_epoch: i64,
}

/// Authoritative Control Plane partner epoch snapshot (`staff_epoch`, `assignment_epoch`,
/// `engagement_epoch`) for instant `< 1s` session & token revocation (`M11`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpPartnerEpochs {
    /// `cp_partner_firm.staff_epoch`.
    pub staff_epoch: i64,
    /// `cp_partner_firm.status`.
    pub firm_status: String,
    /// `cp_partner_staff.assignment_epoch`.
    pub assignment_epoch: i64,
    /// `cp_partner_staff.status`.
    pub staff_status: String,
    /// `cp_partner_client_grant.engagement_epoch`.
    pub engagement_epoch: i64,
    /// `cp_partner_client_grant.status`.
    pub grant_status: String,
    /// Active `cp_partner_pool_assignment.conveyor_role` for `(firm, staff, org)`.
    pub active_lane_role: Option<String>,
    /// `cp_partner_pool_assignment.is_active`.
    pub pool_assignment_active: bool,
    /// `cp_partner_pool_assignment.assignment_epoch`.
    pub pool_assignment_epoch: Option<i64>,
    /// `cp_partner_pool_assignment.engagement_epoch`.
    pub pool_engagement_epoch: Option<i64>,
}

/// Control Plane repository over `aifina_cp`.
pub struct TenantPodRepo;

impl TenantPodRepo {
    /// Inserts or updates a `cp_tenant_account` row.
    pub async fn upsert_tenant_account(
        cp_pool: &PgPool,
        rec: &TenantAccountRecord,
    ) -> Result<(), PgStoreError> {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_account
                 (id, owner_identity_id, external_flex_account_uuid, display_name, tier_plan, holding_affinity_hex)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (id) DO UPDATE SET
                 owner_identity_id = EXCLUDED.owner_identity_id,
                 external_flex_account_uuid = EXCLUDED.external_flex_account_uuid,
                 display_name = EXCLUDED.display_name,
                 tier_plan = EXCLUDED.tier_plan,
                 holding_affinity_hex = EXCLUDED.holding_affinity_hex,
                 updated_at = now()",
        )
        .bind(&rec.id)
        .bind(&rec.owner_identity_id)
        .bind(&rec.external_flex_account_uuid)
        .bind(&rec.display_name)
        .bind(&rec.tier_plan)
        .bind(&rec.holding_affinity_hex)
        .execute(cp_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        Ok(())
    }

    /// Inserts or updates a `cp_pod_catalog` entry.
    pub async fn upsert_pod(cp_pool: &PgPool, pod: &PodCatalogEntry) -> Result<(), PgStoreError> {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_pod_catalog
                 (pod_id, tier_kind, region_code, odyssey_rw_endpoint, odyssey_ro_endpoint,
                  direct_pg_migrator_dsn_ref, capacity_max_orgs, active_orgs_count,
                  approx_journal_lines, status)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (pod_id) DO UPDATE SET
                 odyssey_rw_endpoint = EXCLUDED.odyssey_rw_endpoint,
                 odyssey_ro_endpoint = EXCLUDED.odyssey_ro_endpoint,
                 direct_pg_migrator_dsn_ref = EXCLUDED.direct_pg_migrator_dsn_ref,
                 capacity_max_orgs = EXCLUDED.capacity_max_orgs,
                 active_orgs_count = EXCLUDED.active_orgs_count,
                 approx_journal_lines = EXCLUDED.approx_journal_lines,
                 status = EXCLUDED.status,
                 updated_at = now()",
        )
        .bind(&pod.pod_id)
        .bind(pod.tier_kind.as_sql_str())
        .bind(&pod.region_code)
        .bind(&pod.odyssey_rw_endpoint)
        .bind(&pod.odyssey_ro_endpoint)
        .bind(&pod.direct_pg_migrator_dsn_ref)
        .bind(pod.capacity_max_orgs)
        .bind(pod.active_orgs_count)
        .bind(pod.approx_journal_lines)
        .bind(pod.status.as_sql_str())
        .execute(cp_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        Ok(())
    }

    /// Loads current placement + pod endpoints for `org_id`.
    pub async fn get_org_placement(
        cp_pool: &PgPool,
        org_id: &str,
    ) -> Result<Option<TenantPlacementRecord>, PgStoreError> {
        let row = sqlx::query(
            "WITH winner AS (
                 SELECT org_id, tenant_account_id, pod_id, db_name, placement_epoch, freeze_state,
                        (freeze_state = 'ACTIVE') AS is_active, 0 AS src FROM aifina_cp.org_placement WHERE org_id = $1
                 UNION ALL
                 SELECT org_id, tenant_account_id, pod_id, db_name, placement_epoch, freeze_state,
                        (freeze_state = 'ACTIVE') AS is_active, 1 AS src FROM aifina_cp.cp_tenant_placement WHERE org_id = $1
                 ORDER BY placement_epoch DESC, is_active ASC, src ASC LIMIT 1
             )
             SELECT w.org_id, w.tenant_account_id, w.pod_id, w.db_name,
                    COALESCE(p.affinity_bucket, 0)::INT4 AS affinity_bucket, COALESCE(p.quota_rank, 100)::INT4 AS quota_rank,
                    w.placement_epoch, w.freeze_state, c.odyssey_rw_endpoint, c.odyssey_ro_endpoint, c.tier_kind
             FROM winner w JOIN aifina_cp.cp_pod_catalog c ON c.pod_id = w.pod_id
             LEFT JOIN aifina_cp.cp_tenant_placement p ON p.org_id = w.org_id",
        )
        .bind(org_id)
        .fetch_optional(cp_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        row.map(|r| {
            let tier_str: String = r.get("tier_kind");
            Ok(TenantPlacementRecord {
                org_id: r.get("org_id"),
                tenant_account_id: r.get("tenant_account_id"),
                pod_id: r.get("pod_id"),
                db_name: r.get("db_name"),
                affinity_bucket: r.get("affinity_bucket"),
                quota_rank: r.get("quota_rank"),
                placement_epoch: r.get("placement_epoch"),
                freeze_state: r.get("freeze_state"),
                odyssey_rw_endpoint: r.get("odyssey_rw_endpoint"),
                odyssey_ro_endpoint: r.get("odyssey_ro_endpoint"),
                tier_kind: PodTierKind::from_sql_str(&tier_str)?,
            })
        })
        .transpose()
    }

    /// Executes hardened `SECURITY DEFINER` CAS transition `aifina_cp.cp_cas_placement(...)`.
    pub async fn cas_placement_epoch(
        cp_pool: &PgPool,
        org_id: &str,
        expected_epoch: i64,
        new_pod_id: &str,
        new_db_name: &str,
        new_freeze_state: &str,
    ) -> Result<i64, PgStoreError> {
        let next_epoch: i64 =
            sqlx::query_scalar("SELECT aifina_cp.cp_cas_placement($1, $2, $3, $4, $5)")
                .bind(org_id)
                .bind(expected_epoch)
                .bind(new_pod_id)
                .bind(new_db_name)
                .bind(new_freeze_state)
                .fetch_one(cp_pool)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        Ok(next_epoch)
    }

    /// Executes hardened `SECURITY DEFINER` `aifina_cp.cp_bump_partner_staff_epoch(...)`.
    pub async fn bump_partner_staff_epoch(
        cp_pool: &PgPool,
        partner_firm_id: &str,
        expected_epoch: i64,
    ) -> Result<i64, PgStoreError> {
        let next_epoch: i64 =
            sqlx::query_scalar("SELECT aifina_cp.cp_bump_partner_staff_epoch($1, $2)")
                .bind(partner_firm_id)
                .bind(expected_epoch)
                .fetch_one(cp_pool)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        Ok(next_epoch)
    }

    /// Reads the live `ACTIVE` `aifina_cp.cp_partner_client_grant` row for `(partner_firm_id, org_id)`.
    pub async fn get_active_partner_client_grant(
        cp_pool: &PgPool,
        partner_firm_id: &str,
        org_id: &str,
    ) -> Result<Option<CpPartnerClientGrantRow>, PgStoreError> {
        let row = sqlx::query(
            "SELECT partner_firm_id, org_id, mchd_registry_guid, status, engagement_epoch
             FROM aifina_cp.cp_partner_client_grant
             WHERE partner_firm_id = $1
               AND org_id = $2
               AND status = 'ACTIVE'",
        )
        .bind(partner_firm_id)
        .bind(org_id)
        .fetch_optional(cp_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        Ok(row.map(|r| CpPartnerClientGrantRow {
            partner_firm_id: r.get("partner_firm_id"),
            org_id: r.get("org_id"),
            mchd_registry_guid: r.get("mchd_registry_guid"),
            status: r.get("status"),
            engagement_epoch: r.get("engagement_epoch"),
        }))
    }

    /// Returns `true` iff `org_id` currently has an `ACTIVE` row in `aifina_cp.cp_partner_client_grant`.
    pub async fn has_active_partner_grant_for_org(
        cp_pool: &PgPool,
        org_id: &str,
    ) -> Result<bool, PgStoreError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM aifina_cp.cp_partner_client_grant
                 WHERE org_id = $1 AND status = 'ACTIVE'
             )",
        )
        .bind(org_id)
        .fetch_one(cp_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        Ok(exists)
    }

    /// Reads the live authoritative `(staff_epoch, assignment_epoch, engagement_epoch)` triple
    /// from `aifina_cp.{cp_partner_firm, cp_partner_staff, cp_partner_client_grant}`.
    pub async fn get_partner_session_epochs(
        cp_pool: &PgPool,
        partner_firm_id: &str,
        staff_identity_id: &str,
        org_id: &str,
    ) -> Result<Option<CpPartnerEpochs>, PgStoreError> {
        let row = sqlx::query(
            "SELECT f.staff_epoch, f.status AS firm_status,
                    s.assignment_epoch, s.status AS staff_status,
                    g.engagement_epoch, g.status AS grant_status,
                    pa.conveyor_role AS pool_lane_role,
                    COALESCE(pa.is_active, FALSE) AS pool_active,
                    pa.assignment_epoch AS pool_assignment_epoch,
                    pa.engagement_epoch AS pool_engagement_epoch
             FROM aifina_cp.cp_partner_firm f
             JOIN aifina_cp.cp_partner_staff s
               ON s.partner_firm_id = f.id AND s.identity_id = $2
             JOIN aifina_cp.cp_partner_client_grant g
               ON g.partner_firm_id = f.id AND g.org_id = $3
             LEFT JOIN aifina_cp.cp_partner_pool_assignment pa
               ON pa.partner_firm_id = f.id AND pa.staff_id = s.id
              AND pa.client_org_id = $3 AND pa.is_active = TRUE
             WHERE f.id = $1
             ORDER BY g.engagement_epoch DESC
             LIMIT 1",
        )
        .bind(partner_firm_id)
        .bind(staff_identity_id)
        .bind(org_id)
        .fetch_optional(cp_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        Ok(row.map(|r| CpPartnerEpochs {
            staff_epoch: r.get("staff_epoch"),
            firm_status: r.get("firm_status"),
            assignment_epoch: r.get("assignment_epoch"),
            staff_status: r.get("staff_status"),
            engagement_epoch: r.get("engagement_epoch"),
            grant_status: r.get("grant_status"),
            active_lane_role: r.get("pool_lane_role"),
            pool_assignment_active: r.get("pool_active"),
            pool_assignment_epoch: r.get("pool_assignment_epoch"),
            pool_engagement_epoch: r.get("pool_engagement_epoch"),
        }))
    }
}
