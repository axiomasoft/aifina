//! PostgreSQL Control Plane repository for `PartnerEpochRepository` and shared commit locks.

use aifina_core::PrefixedUlid;
use aifina_partners::PartnerError;
use aifina_partners::conveyor::ConveyorRole;
use aifina_partners::staff_epoch_revoker::{
    LivePartnerEpochs, PartnerEpochRepository, StaffRevocationRecord, TrustedStaffRevision,
};
use aifina_ports::BoxFuture;
use sqlx::{PgPool, Postgres, Row, Transaction};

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
}

/// Acquires a short Control Plane `FOR SHARE` row lock on `(firm, staff, assignment, grant)`
/// and verifies all rows are `ACTIVE` and epochs match. Caller holds the returned transaction
/// across pod TX2 commit to linearize with concurrent `revoke_staff_instant` / `handover`.
pub async fn acquire_cp_partner_shared_lock(
    cp_pool: &PgPool,
    partner_firm_id: &str,
    staff_identity_id: &str,
    org_id: &str,
    expected_staff_epoch: i64,
    expected_assignment_epoch: i64,
    expected_engagement_epoch: i64,
) -> Result<Transaction<'static, Postgres>, PartnerError> {
    let mut tx = cp_pool
        .begin()
        .await
        .map_err(|e| PartnerError::Backend(format!("cp shared lock begin failed: {e}")))?;

    let row = sqlx::query(
        "SELECT f.staff_epoch, f.status AS firm_status,
                s.assignment_epoch, s.status AS staff_status,
                g.engagement_epoch, g.status AS grant_status,
                pa.is_active AS pool_active, pa.assignment_epoch AS pool_assign_epoch,
                pa.engagement_epoch AS pool_eng_epoch
         FROM aifina_cp.cp_partner_firm f
         JOIN aifina_cp.cp_partner_staff s
           ON s.partner_firm_id = f.id AND s.identity_id = $2
         JOIN aifina_cp.cp_partner_client_grant g
           ON g.partner_firm_id = f.id AND g.org_id = $3 AND g.status = 'ACTIVE'
         LEFT JOIN aifina_cp.cp_partner_pool_assignment pa
           ON pa.partner_firm_id = f.id AND pa.staff_id = s.id
          AND pa.client_org_id = $3 AND pa.is_active = TRUE
         WHERE f.id = $1
         FOR SHARE OF f, s, g",
    )
    .bind(partner_firm_id)
    .bind(staff_identity_id)
    .bind(org_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| PartnerError::Backend(format!("cp shared lock query failed: {e}")))?;

    let Some(r) = row else {
        return Err(PartnerError::Revoked(format!(
            "no active partner binding for ({partner_firm_id}, {staff_identity_id}, {org_id})"
        )));
    };

    let firm_status: String = r.get("firm_status");
    let staff_status: String = r.get("staff_status");
    let grant_status: String = r.get("grant_status");
    let staff_epoch: i64 = r.get("staff_epoch");
    let assignment_epoch: i64 = r.get("assignment_epoch");
    let engagement_epoch: i64 = r.get("engagement_epoch");
    let pool_active: Option<bool> = r.get("pool_active");

    if firm_status != "ACTIVE"
        || staff_status != "ACTIVE"
        || grant_status != "ACTIVE"
        || pool_active != Some(true)
    {
        return Err(PartnerError::Revoked(
            "partner binding or pool assignment is not ACTIVE".to_owned(),
        ));
    }
    if staff_epoch != expected_staff_epoch
        || assignment_epoch != expected_assignment_epoch
        || engagement_epoch != expected_engagement_epoch
    {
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
