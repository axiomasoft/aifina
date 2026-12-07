//! PostgreSQL Control Plane repository for `PartnerEpochRepository`, firm authority checks,
//! transitive CP partner delegations, and `FOR SHARE` commit locks across pod TX2.

use aifina_core::PrefixedUlid;
use aifina_partners::PartnerError;
use aifina_partners::conveyor::ConveyorRole;
use aifina_partners::staff_epoch_revoker::{
    LivePartnerEpochs, PartnerEpochRepository, StaffRevocationRecord, TrustedStaffRevision,
};
use aifina_ports::BoxFuture;
use sqlx::{PgPool, Postgres, Row, Transaction};

/// Live CP partner status for an actor on an organization (used for direct `CommandBus` and
/// dual-control `REVOKED_BY_STAFF_EPOCH` re-verification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveActorPartnerStatus {
    /// Partner firm ID.
    pub partner_firm_id: String,
    /// Authoritative `cp_partner_firm.staff_epoch`.
    pub staff_epoch: i64,
    /// `cp_partner_firm.status`.
    pub firm_status: String,
    /// Authoritative `cp_partner_staff.assignment_epoch`.
    pub assignment_epoch: i64,
    /// `cp_partner_staff.status`.
    pub staff_status: String,
    /// Authoritative `cp_partner_client_grant.engagement_epoch`.
    pub engagement_epoch: i64,
    /// `cp_partner_client_grant.status`.
    pub grant_status: String,
    /// Active `cp_partner_pool_assignment.is_active`.
    pub pool_assignment_active: bool,
    /// Active `cp_partner_pool_assignment.conveyor_role`.
    pub active_lane_role: Option<ConveyorRole>,
    /// Whether this actor is also the direct owner of `org_id` in `cp_tenant_account`.
    pub is_direct_org_owner: bool,
}

impl LiveActorPartnerStatus {
    /// Effective live `staff_epoch` for dual-control checks: returns `u64::MAX` when revoked/terminated
    /// or pool/grant is inactive so any approval signed before revocation triggers `REVOKED_BY_STAFF_EPOCH`.
    #[must_use]
    pub fn effective_approval_staff_epoch(&self) -> u64 {
        if self.firm_status != "ACTIVE"
            || self.staff_status != "ACTIVE"
            || self.grant_status != "ACTIVE"
            || !self.pool_assignment_active
        {
            return u64::MAX;
        }
        u64::try_from(self.staff_epoch.max(1)).unwrap_or(u64::MAX)
    }
}

/// Active Control Plane transitive delegation row (`aifina_cp.cp_partner_delegation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCpDelegation {
    /// Delegation ID (`del_...`).
    pub id: String,
    /// Delegator's partner firm ID.
    pub partner_firm_id: String,
    /// Target org ID.
    pub org_id: String,
    /// Original partner staff delegator identity (`usr_...`).
    pub from_identity_id: String,
    /// Delegatee identity (`usr_...`).
    pub to_identity_id: String,
    /// Captured `staff_epoch` at delegation issuance.
    pub delegator_staff_epoch: i64,
    /// Captured `assignment_epoch` at delegation issuance.
    pub delegator_assignment_epoch: i64,
    /// Captured `engagement_epoch` at delegation issuance.
    pub delegator_engagement_epoch: i64,
}

/// Real PostgreSQL Control Plane implementation of [`PartnerEpochRepository`].
#[derive(Clone)]
pub struct PgPartnerEpochRepository {
    cp_pool: PgPool,
}

impl PgPartnerEpochRepository {
    /// Creates a new [`PgPartnerEpochRepository`] backed by the Control Plane `PgPool`.
    #[must_use]
    pub fn new(cp_pool: PgPool) -> Self {
        Self { cp_pool }
    }

    /// Returns a reference to the underlying Control Plane `PgPool`.
    #[must_use]
    pub fn cp_pool(&self) -> &PgPool {
        &self.cp_pool
    }

    /// Verifies that `actor_id` is the `owner_identity_id` of an `ACTIVE` `cp_partner_firm`.
    pub async fn verify_firm_owner(
        &self,
        partner_firm_id: &str,
        actor_id: &str,
    ) -> Result<bool, PartnerError> {
        let ok: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM aifina_cp.cp_partner_firm
                 WHERE id = $1 AND status = 'ACTIVE' AND owner_identity_id = $2
             )",
        )
        .bind(partner_firm_id)
        .bind(actor_id)
        .fetch_one(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("verify_firm_owner failed: {e}")))?;
        Ok(ok)
    }

    /// Queries live CP partner status for `(org_id, identity_id)` if the identity is registered
    /// as partner staff in any firm associated with `org_id` (returns `Ok(None)` for non-partner users).
    pub async fn get_live_actor_partner_status(
        &self,
        org_id: &str,
        identity_id: &str,
    ) -> Result<Option<LiveActorPartnerStatus>, PartnerError> {
        let row = sqlx::query(
            "SELECT f.id AS partner_firm_id, f.staff_epoch, f.status AS firm_status,
                    s.assignment_epoch, s.status AS staff_status,
                    g.engagement_epoch, g.status AS grant_status,
                    COALESCE(pa.is_active, FALSE) AS pool_active,
                    pa.conveyor_role AS pool_lane_role,
                    (a.owner_identity_id = $2) AS is_direct_org_owner
             FROM aifina_cp.cp_partner_staff s
             JOIN aifina_cp.cp_partner_firm f ON f.id = s.partner_firm_id
             JOIN aifina_cp.cp_partner_client_grant g
               ON g.partner_firm_id = f.id AND g.org_id = $1
             JOIN aifina_cp.cp_tenant_placement p ON p.org_id = g.org_id
             JOIN aifina_cp.cp_tenant_account a ON a.id = p.tenant_account_id
             LEFT JOIN aifina_cp.cp_partner_pool_assignment pa
               ON pa.partner_firm_id = f.id AND pa.staff_id = s.id
              AND pa.client_org_id = $1 AND pa.is_active = TRUE
             WHERE s.identity_id = $2
             ORDER BY g.engagement_epoch DESC, s.assignment_epoch DESC
             LIMIT 1",
        )
        .bind(org_id)
        .bind(identity_id)
        .fetch_optional(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("get_live_actor_partner_status failed: {e}")))?;

        let Some(r) = row else {
            return Ok(None);
        };
        let lane_raw: Option<String> = r.get("pool_lane_role");
        let active_lane_role = lane_raw.as_deref().map(ConveyorRole::parse).transpose()?;
        Ok(Some(LiveActorPartnerStatus {
            partner_firm_id: r.get("partner_firm_id"),
            staff_epoch: r.get("staff_epoch"),
            firm_status: r.get("firm_status"),
            assignment_epoch: r.get("assignment_epoch"),
            staff_status: r.get("staff_status"),
            engagement_epoch: r.get("engagement_epoch"),
            grant_status: r.get("grant_status"),
            pool_assignment_active: r.get("pool_active"),
            active_lane_role,
            is_direct_org_owner: r.get("is_direct_org_owner"),
        }))
    }

    /// Validates all CP transitive partner delegations granted to `to_identity_id` on `org_id`.
    /// Fails closed with [`PartnerError::Revoked`] if a delegation was revoked/expired or its
    /// delegator's live CP `(staff_epoch, assignment_epoch, engagement_epoch)` or active pool moved.
    pub async fn validate_cp_delegations_for_actor(
        &self,
        org_id: &str,
        to_identity_id: &str,
    ) -> Result<Vec<ActiveCpDelegation>, PartnerError> {
        let rows = sqlx::query(
            "SELECT d.id, d.partner_firm_id, d.org_id, d.from_identity_id, d.to_identity_id,
                    d.delegator_staff_epoch, d.delegator_assignment_epoch, d.delegator_engagement_epoch,
                    (d.revoked_at IS NOT NULL OR d.expires_at <= now()) AS del_expired_or_revoked,
                    f.staff_epoch, f.status AS firm_status,
                    s.assignment_epoch, s.status AS staff_status,
                    g.engagement_epoch, g.status AS grant_status,
                    COALESCE(pa.is_active, FALSE) AS pool_active
             FROM aifina_cp.cp_partner_delegation d
             JOIN aifina_cp.cp_partner_firm f ON f.id = d.partner_firm_id
             JOIN aifina_cp.cp_partner_staff s
               ON s.partner_firm_id = d.partner_firm_id AND s.identity_id = d.from_identity_id
             JOIN aifina_cp.cp_partner_client_grant g
               ON g.partner_firm_id = d.partner_firm_id AND g.org_id = d.org_id
             LEFT JOIN aifina_cp.cp_partner_pool_assignment pa
               ON pa.partner_firm_id = d.partner_firm_id AND pa.staff_id = s.id
              AND pa.client_org_id = d.org_id AND pa.is_active = TRUE
             WHERE d.org_id = $1 AND d.to_identity_id = $2
             ORDER BY g.engagement_epoch DESC",
        )
        .bind(org_id)
        .bind(to_identity_id)
        .fetch_all(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("validate_cp_delegations failed: {e}")))?;

        let mut active = Vec::with_capacity(rows.len());
        for r in rows {
            let expired_or_rev: bool = r.get("del_expired_or_revoked");
            let firm_status: String = r.get("firm_status");
            let staff_status: String = r.get("staff_status");
            let grant_status: String = r.get("grant_status");
            let pool_active: bool = r.get("pool_active");
            let live_se: i64 = r.get("staff_epoch");
            let live_ae: i64 = r.get("assignment_epoch");
            let live_ee: i64 = r.get("engagement_epoch");
            let del_se: i64 = r.get("delegator_staff_epoch");
            let del_ae: i64 = r.get("delegator_assignment_epoch");
            let del_ee: i64 = r.get("delegator_engagement_epoch");
            let from_id: String = r.get("from_identity_id");

            if expired_or_rev
                || firm_status != "ACTIVE"
                || staff_status != "ACTIVE"
                || grant_status != "ACTIVE"
                || !pool_active
                || live_se != del_se
                || live_ae != del_ae
                || live_ee != del_ee
            {
                return Err(PartnerError::Revoked(format!(
                    "transitive partner delegation from `{from_id}` revoked (status={firm_status}/{staff_status}/{grant_status}, pool={pool_active}, epochs=({del_se},{del_ae},{del_ee}) vs ({live_se},{live_ae},{live_ee}))"
                )));
            }
            active.push(ActiveCpDelegation {
                id: r.get("id"),
                partner_firm_id: r.get("partner_firm_id"),
                org_id: r.get("org_id"),
                from_identity_id: from_id,
                to_identity_id: r.get("to_identity_id"),
                delegator_staff_epoch: del_se,
                delegator_assignment_epoch: del_ae,
                delegator_engagement_epoch: del_ee,
            });
        }
        Ok(active)
    }

    /// Queries the authoritative maximum `engagement_epoch` for `org_id` in Control Plane.
    pub async fn live_max_engagement_epoch(
        &self,
        org_id: &str,
    ) -> Result<Option<i64>, PartnerError> {
        let ep: Option<i64> = sqlx::query_scalar(
            "SELECT GREATEST(
                 COALESCE((SELECT MAX(engagement_epoch) FROM aifina_cp.cp_partner_client_grant WHERE org_id = $1), 0),
                 COALESCE((SELECT MAX(new_engagement_epoch) FROM aifina_cp.cp_partner_handover WHERE org_id = $1), 0)
             )",
        )
        .bind(org_id)
        .fetch_one(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("live_max_engagement_epoch failed: {e}")))?;
        Ok(ep.filter(|&v| v > 0))
    }
}

/// Acquires a short Control Plane `FOR SHARE` row lock on ALL FOUR partner rows
/// (`cp_partner_firm`, `cp_partner_staff`, `cp_partner_client_grant`, `cp_partner_pool_assignment`)
/// and verifies all rows are `ACTIVE`, lane matches (when specified), and all three epochs match.
/// Caller holds the returned transaction across pod TX2 commit to linearize with concurrent
/// `revoke_staff_instant` and `Client Handover`.
#[allow(clippy::too_many_arguments)]
pub async fn acquire_cp_partner_shared_lock(
    cp_pool: &PgPool,
    partner_firm_id: &str,
    staff_identity_id: &str,
    org_id: &str,
    expected_staff_epoch: i64,
    expected_assignment_epoch: i64,
    expected_engagement_epoch: i64,
    expected_lane: Option<ConveyorRole>,
) -> Result<Transaction<'static, Postgres>, PartnerError> {
    let mut tx = cp_pool
        .begin()
        .await
        .map_err(|e| PartnerError::Backend(format!("cp shared lock begin failed: {e}")))?;

    let row = sqlx::query(
        "SELECT f.staff_epoch, f.status AS firm_status,
                s.assignment_epoch, s.status AS staff_status,
                g.engagement_epoch, g.status AS grant_status,
                pa.is_active AS pool_active, pa.conveyor_role AS pool_lane_role,
                pa.assignment_epoch AS pool_assign_epoch,
                pa.engagement_epoch AS pool_eng_epoch
         FROM aifina_cp.cp_partner_firm f
         JOIN aifina_cp.cp_partner_staff s
           ON s.partner_firm_id = f.id AND s.identity_id = $2
         JOIN aifina_cp.cp_partner_client_grant g
           ON g.partner_firm_id = f.id AND g.org_id = $3 AND g.status = 'ACTIVE'
         JOIN aifina_cp.cp_partner_pool_assignment pa
           ON pa.partner_firm_id = f.id AND pa.staff_id = s.id
          AND pa.client_org_id = $3 AND pa.is_active = TRUE
         WHERE f.id = $1
         FOR SHARE OF f, s, g, pa",
    )
    .bind(partner_firm_id)
    .bind(staff_identity_id)
    .bind(org_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| PartnerError::Backend(format!("cp shared lock query failed: {e}")))?;

    let Some(r) = row else {
        let _ = tx.rollback().await;
        return Err(PartnerError::Revoked(format!(
            "no active partner binding/pool assignment for ({partner_firm_id}, {staff_identity_id}, {org_id})"
        )));
    };

    let firm_status: String = r.get("firm_status");
    let staff_status: String = r.get("staff_status");
    let grant_status: String = r.get("grant_status");
    let staff_epoch: i64 = r.get("staff_epoch");
    let assignment_epoch: i64 = r.get("assignment_epoch");
    let engagement_epoch: i64 = r.get("engagement_epoch");
    let pool_active: bool = r.get("pool_active");
    let pool_assign_epoch: i64 = r.get("pool_assign_epoch");
    let pool_eng_epoch: i64 = r.get("pool_eng_epoch");
    let lane_raw: String = r.get("pool_lane_role");
    let active_lane = ConveyorRole::parse(&lane_raw)?;

    if firm_status != "ACTIVE"
        || staff_status != "ACTIVE"
        || grant_status != "ACTIVE"
        || !pool_active
    {
        let _ = tx.rollback().await;
        return Err(PartnerError::Revoked(
            "partner binding or pool assignment is not ACTIVE".to_owned(),
        ));
    }
    if let Some(lane) = expected_lane
        && active_lane != lane
    {
        let _ = tx.rollback().await;
        return Err(PartnerError::LanePermissionDenied(format!(
            "active pool lane `{}` != expected `{}`",
            active_lane.as_str(),
            lane.as_str()
        )));
    }
    if staff_epoch != expected_staff_epoch
        || assignment_epoch != expected_assignment_epoch
        || engagement_epoch != expected_engagement_epoch
        || pool_assign_epoch != expected_assignment_epoch
        || pool_eng_epoch != expected_engagement_epoch
    {
        let _ = tx.rollback().await;
        return Err(PartnerError::Revoked(format!(
            "partner epochs ({expected_staff_epoch}, {expected_assignment_epoch}, {expected_engagement_epoch}) != live ({staff_epoch}, {assignment_epoch}, {engagement_epoch})"
        )));
    }
    Ok(tx)
}

impl PartnerEpochRepository for PgPartnerEpochRepository {
    fn revoke_staff_instant<'a>(
        &'a self,
        partner_firm_id: &'a str,
        staff_id: &'a str,
        revoked_by: &'a str,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<StaffRevocationRecord, PartnerError>> {
        Box::pin(async move {
            let revocation_id = PrefixedUlid::generate("prv")
                .map_err(|e| PartnerError::Backend(format!("ULID failed: {e}")))?
                .as_str()
                .to_owned();

            let row = sqlx::query(
                "SELECT out_new_staff_epoch, out_new_assignment_epoch, out_staff_identity_id
                 FROM aifina_cp.cp_revoke_partner_staff_instant($1, $2, $3, $4, $5)",
            )
            .bind(partner_firm_id)
            .bind(staff_id)
            .bind(&revocation_id)
            .bind(revoked_by)
            .bind(reason)
            .fetch_one(&self.cp_pool)
            .await
            .map_err(|e| {
                if let sqlx::Error::Database(ref db_err) = e
                    && db_err.code().as_deref() == Some("42501")
                {
                    return PartnerError::LanePermissionDenied(db_err.message().to_owned());
                }
                PartnerError::Backend(format!("cp_revoke_partner_staff_instant failed: {e}"))
            })?;

            let now_ms = jiff::Timestamp::now().as_millisecond();
            Ok(StaffRevocationRecord {
                revocation_id,
                partner_firm_id: partner_firm_id.to_owned(),
                staff_id: staff_id.to_owned(),
                staff_identity_id: row.get("out_staff_identity_id"),
                new_staff_epoch: row.get("out_new_staff_epoch"),
                new_assignment_epoch: row.get("out_new_assignment_epoch"),
                revoked_at_ms: now_ms,
            })
        })
    }

    fn get_live_epochs<'a>(
        &'a self,
        partner_firm_id: &'a str,
        staff_identity_id: &'a str,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<LivePartnerEpochs>, PartnerError>> {
        Box::pin(async move {
            let row = sqlx::query(
                "SELECT f.staff_epoch, f.status AS firm_status,
                        s.id AS staff_id, s.assignment_epoch, s.status AS staff_status,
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
            .fetch_optional(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("get_live_epochs failed: {e}")))?;

            let Some(r) = row else {
                return Ok(None);
            };
            let lane_raw: Option<String> = r.get("pool_lane_role");
            let active_lane_role = lane_raw.as_deref().map(ConveyorRole::parse).transpose()?;
            Ok(Some(LivePartnerEpochs {
                partner_firm_id: partner_firm_id.to_owned(),
                staff_id: r.get("staff_id"),
                staff_identity_id: staff_identity_id.to_owned(),
                org_id: org_id.to_owned(),
                staff_epoch: r.get("staff_epoch"),
                firm_status: r.get("firm_status"),
                assignment_epoch: r.get("assignment_epoch"),
                staff_status: r.get("staff_status"),
                engagement_epoch: r.get("engagement_epoch"),
                grant_status: r.get("grant_status"),
                active_lane_role,
                pool_assignment_active: r.get("pool_active"),
                pool_assignment_epoch: r.get("pool_assignment_epoch"),
                pool_engagement_epoch: r.get("pool_engagement_epoch"),
            }))
        })
    }

    fn load_trusted_revision<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<Vec<TrustedStaffRevision>, PartnerError>> {
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT f.id AS partner_firm_id, s.identity_id AS staff_identity_id,
                        f.staff_epoch, s.assignment_epoch, s.status
                 FROM aifina_cp.cp_partner_staff s
                 JOIN aifina_cp.cp_partner_firm f ON f.id = s.partner_firm_id",
            )
            .fetch_all(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("load_trusted_revision failed: {e}")))?;

            Ok(rows
                .into_iter()
                .map(|r| TrustedStaffRevision {
                    partner_firm_id: r.get("partner_firm_id"),
                    staff_identity_id: r.get("staff_identity_id"),
                    staff_epoch: r.get("staff_epoch"),
                    assignment_epoch: r.get("assignment_epoch"),
                    status: r.get("status"),
                })
                .collect())
        })
    }
}
