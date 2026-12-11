//! PostgreSQL Control Plane repository for `cp_partner_firm.dtcg_brand_tokens_jcs`.

use aifina_partners::PartnerError;
use sqlx::{PgPool, Row};

/// Real PostgreSQL Control Plane repository for partner white-label `DTCG oklch` tokens.
#[derive(Clone)]
pub struct PgPartnerBrandRepository {
    cp_pool: PgPool,
}

impl PgPartnerBrandRepository {
    /// Creates a new [`PgPartnerBrandRepository`].
    #[must_use]
    pub fn new(cp_pool: PgPool) -> Self {
        Self { cp_pool }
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

    /// Reads `dtcg_brand_tokens_jcs` for `partner_firm_id` when the firm and client org
    /// have an `ACTIVE` `cp_partner_client_grant`.
    pub async fn get_theme_for_firm_and_org(
        &self,
        partner_firm_id: &str,
        org_id: &str,
    ) -> Result<Option<String>, PartnerError> {
        let row = sqlx::query(
            "SELECT f.dtcg_brand_tokens_jcs
             FROM aifina_cp.cp_partner_firm f
             JOIN aifina_cp.cp_partner_client_grant g
               ON g.partner_firm_id = f.id
             WHERE f.id = $1
               AND f.status = 'ACTIVE'
               AND g.org_id = $2
               AND g.status = 'ACTIVE'
             LIMIT 1",
        )
        .bind(partner_firm_id)
        .bind(org_id)
        .fetch_optional(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("get_theme_for_firm_and_org failed: {e}")))?;

        Ok(row.map(|r| r.get("dtcg_brand_tokens_jcs")))
    }

    /// Persists compiled `dtcg_brand_tokens_jcs` into `aifina_cp.cp_partner_firm` ONLY when
    /// `actor_id` is the authoritative `owner_identity_id` of the `ACTIVE` firm.
    pub async fn update_brand_tokens_authorized(
        &self,
        partner_firm_id: &str,
        actor_id: &str,
        dtcg_brand_tokens_jcs: &str,
    ) -> Result<(), PartnerError> {
        let res = sqlx::query(
            "UPDATE aifina_cp.cp_partner_firm
             SET dtcg_brand_tokens_jcs = $3,
                 updated_at = now()
             WHERE id = $1
               AND status = 'ACTIVE'
               AND owner_identity_id = $2",
        )
        .bind(partner_firm_id)
        .bind(actor_id)
        .bind(dtcg_brand_tokens_jcs)
        .execute(&self.cp_pool)
        .await
        .map_err(|e| {
            PartnerError::Backend(format!("update_brand_tokens_authorized failed: {e}"))
        })?;

        if res.rows_affected() == 0 {
            return Err(PartnerError::LanePermissionDenied(format!(
                "actor `{actor_id}` is not authorized owner of ACTIVE partner firm `{partner_firm_id}`"
            )));
        }
        Ok(())
    }
}
