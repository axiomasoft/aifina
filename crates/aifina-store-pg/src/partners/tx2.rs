//! Data Plane TX2 enforcement for `partner_confirmation_tokens` and `agt_autonomy_grants`
//! (`issuer_engagement_id` / `engagement_epoch`) returning HTTP `409` on stale engagement epochs.

use aifina_partners::PartnerError;
use sqlx::{PgPool, Row};

use crate::pool_factory::PgStoreError;
use crate::tenant_tx::TenantTx;

async fn query_live_cp_engagement_epoch(
    cp_pool: &PgPool,
    org_id: &str,
) -> Result<Option<i64>, PgStoreError> {
    let ep: Option<i64> = sqlx::query_scalar(
        "SELECT GREATEST(
             COALESCE((SELECT MAX(engagement_epoch) FROM aifina_cp.cp_partner_client_grant WHERE org_id = $1), 0),
             COALESCE((SELECT MAX(new_engagement_epoch) FROM aifina_cp.cp_partner_handover WHERE org_id = $1), 0)
         )",
    )
    .bind(org_id)
    .fetch_one(cp_pool)
    .await
    .map_err(|e| PgStoreError::Backend(format!("query live cp engagement_epoch failed: {e}")))?;
    Ok(ep.filter(|&v| v > 0))
}

/// Validates and atomically consumes an in-flight `partner_confirmation_tokens` record inside pod TX2.
///
/// Rejects with [`PgStoreError::StaleEngagementConflict`] (`HTTP 409 aifina.state.conflict`) when:
/// - the token is missing or not in `'PREPARED'` status (e.g. `'INVALIDATED'` by handover or already consumed),
/// - the token's `engagement_epoch` is strictly behind Control Plane's live `engagement_epoch`
///   (takes effect IMMEDIATELY after CP handover `COMMIT`, even before background pod cutover runs!).
pub async fn verify_and_consume_confirmation_token_in_tx(
    tx: &mut TenantTx<'_>,
    cp_pool: Option<&PgPool>,
    org_id: &str,
    token_id: &str,
) -> Result<(), PgStoreError> {
    let live_cp_epoch = match cp_pool {
        Some(cp) => query_live_cp_engagement_epoch(cp, org_id).await?,
        None => None,
    };

    let row = sqlx::query(
        "SELECT engagement_epoch, status
         FROM public.partner_confirmation_tokens
         WHERE token_id = $1 AND org_id = $2
         FOR UPDATE",
    )
    .bind(token_id)
    .bind(org_id)
    .fetch_optional(tx.conn())
    .await
    .map_err(|e| {
        PgStoreError::Backend(format!("select partner_confirmation_tokens failed: {e}"))
    })?;

    let Some(r) = row else {
        let err = PartnerError::StaleEngagementConflict(format!(
            "confirmation token `{token_id}` not found for org `{org_id}`"
        ));
        return Err(PgStoreError::StaleEngagementConflict(err.to_string()));
    };

    let tok_epoch: i64 = r.get("engagement_epoch");
    let tok_status: String = r.get("status");
    if tok_status != "PREPARED" {
        let err = PartnerError::StaleEngagementConflict(format!(
            "confirmation token `{token_id}` invalidated or already consumed (status={tok_status}, epoch={tok_epoch})"
        ));
        return Err(PgStoreError::StaleEngagementConflict(err.to_string()));
    }
    if let Some(cp_ep) = live_cp_epoch
        && tok_epoch < cp_ep
    {
        let err = PartnerError::StaleEngagementConflict(format!(
            "confirmation token `{token_id}` engagement_epoch {tok_epoch} < live CP engagement_epoch {cp_ep}"
        ));
        return Err(PgStoreError::StaleEngagementConflict(err.to_string()));
    }

    let res = sqlx::query(
        "UPDATE public.partner_confirmation_tokens
         SET status = 'CONSUMED'
         WHERE token_id = $1 AND org_id = $2 AND status = 'PREPARED'",
    )
    .bind(token_id)
    .bind(org_id)
    .execute(tx.conn())
    .await
    .map_err(|e| {
        PgStoreError::Backend(format!("consume partner_confirmation_tokens failed: {e}"))
    })?;

    if res.rows_affected() != 1 {
        let err = PartnerError::StaleEngagementConflict(format!(
            "confirmation token `{token_id}` concurrent state conflict"
        ));
        return Err(PgStoreError::StaleEngagementConflict(err.to_string()));
    }
    Ok(())
}

/// Validates an autopilot `public.agt_autonomy_grants` mandate inside pod TX2 against BOTH pod
/// row status AND live Control Plane `(issuer_engagement_id, engagement_epoch)` so handover
/// invalidates partner-issued autopilot grants IMMEDIATELY on CP `COMMIT` (HTTP `409`).
pub async fn verify_autonomy_grant_in_tx(
    tx: &mut TenantTx<'_>,
    cp_pool: Option<&PgPool>,
    org_id: &str,
    grant_id: &str,
) -> Result<(), PgStoreError> {
    let row = sqlx::query(
        "SELECT issuer_engagement_id, engagement_epoch, status
         FROM public.agt_autonomy_grants
         WHERE id = $1 AND org_id = $2
         FOR SHARE",
    )
    .bind(grant_id)
    .bind(org_id)
    .fetch_optional(tx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("select agt_autonomy_grants failed: {e}")))?;

    let Some(r) = row else {
        let err = PartnerError::StaleEngagementConflict(format!(
            "autonomy grant `{grant_id}` not found for org `{org_id}`"
        ));
        return Err(PgStoreError::StaleEngagementConflict(err.to_string()));
    };

    let issuer_engagement_id: Option<String> = r.get("issuer_engagement_id");
    let grant_epoch: i64 = r.get("engagement_epoch");
    let status: String = r.get("status");
    if status != "ACTIVE" {
        let err = PartnerError::StaleEngagementConflict(format!(
            "autonomy grant `{grant_id}` status is `{status}` (revoked)"
        ));
        return Err(PgStoreError::StaleEngagementConflict(err.to_string()));
    }

    if let (Some(eng_id), Some(cp)) = (issuer_engagement_id.as_deref(), cp_pool) {
        let cp_row = sqlx::query(
            "SELECT status, engagement_epoch
             FROM aifina_cp.cp_partner_client_grant
             WHERE id = $1 AND org_id = $2",
        )
        .bind(eng_id)
        .bind(org_id)
        .fetch_optional(cp)
        .await
        .map_err(|e| PgStoreError::Backend(format!("check issuer_engagement_id failed: {e}")))?;

        let Some(cpr) = cp_row else {
            let err = PartnerError::StaleEngagementConflict(format!(
                "autonomy grant `{grant_id}` issuer_engagement_id `{eng_id}` missing in CP"
            ));
            return Err(PgStoreError::StaleEngagementConflict(err.to_string()));
        };
        let cp_status: String = cpr.get("status");
        let cp_ep: i64 = cpr.get("engagement_epoch");
        if cp_status != "ACTIVE" || cp_ep != grant_epoch {
            let err = PartnerError::StaleEngagementConflict(format!(
                "autonomy grant `{grant_id}` invalidated by CP engagement `{eng_id}` (status={cp_status}, epoch {grant_epoch} != {cp_ep})"
            ));
            return Err(PgStoreError::StaleEngagementConflict(err.to_string()));
        }
    }

    Ok(())
}
