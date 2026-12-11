//! Dual-DB 60-second single-use JTI replay guard over `integ_sibling_jti_claim`.

use aifina_core::{OrgId, ProblemDetails};
use aifina_ports::{DualDbSqlTx, SqlParam};

use super::{Claim, RETENTION_MS, invalid, replayed};

/// Atomically claims a single-use sibling token `jti` for [`RETENTION_MS`] (`60s`) inside
/// an active [`DualDbSqlTx`] (`integ_sibling_jti_claim`).
///
/// Rejects any active duplicate with `401 aifina.auth.sibling_token_replayed`, while allowing
/// expired claims (`expires_at_utc_ms <= now_utc_ms`) to be replaced cleanly.
pub async fn claim_jti_single_use(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    issuer: &str,
    claim: &Claim<'_>,
    now_utc_ms: i64,
) -> Result<(), ProblemDetails> {
    if claim.jti.trim().is_empty() || issuer.trim().is_empty() {
        return Err(invalid("sibling JTI and issuer must be non-empty"));
    }
    let epoch = i64::try_from(claim.sibling_policy_epoch)
        .map_err(|_| invalid("sibling_policy_epoch exceeds i64"))?;
    let lock_key = format!("integ:sibling_jti:{}", claim.jti);
    tx.lock_entity(org_id.as_str(), &lock_key).await?;

    let rows = tx
        .query_rows(
            "SELECT expires_at_utc_ms FROM integ_sibling_jti_claim \
             WHERE org_id = $1 AND jti = $2",
            vec![SqlParam::from(org_id.as_str()), SqlParam::from(claim.jti)],
        )
        .await?;

    let expires_at_utc_ms = now_utc_ms.saturating_add(RETENTION_MS);
    if let Some(row) = rows.first() {
        if row.i("expires_at_utc_ms")? > now_utc_ms {
            return Err(replayed());
        }
        tx.execute(
            "UPDATE integ_sibling_jti_claim \
             SET issuer = $3, sibling_policy_epoch = $4, correlation_id = $5, \
                 claimed_at_utc_ms = $6, expires_at_utc_ms = $7 \
             WHERE org_id = $1 AND jti = $2",
            vec![
                SqlParam::from(org_id.as_str()),
                SqlParam::from(claim.jti),
                SqlParam::from(issuer),
                SqlParam::from(epoch),
                SqlParam::from(claim.correlation_id.as_str()),
                SqlParam::from(now_utc_ms),
                SqlParam::from(expires_at_utc_ms),
            ],
        )
        .await?;
        return Ok(());
    }

    tx.execute(
        "INSERT INTO integ_sibling_jti_claim \
         (org_id, jti, issuer, sibling_policy_epoch, correlation_id, claimed_at_utc_ms, expires_at_utc_ms) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        vec![
            SqlParam::from(org_id.as_str()),
            SqlParam::from(claim.jti),
            SqlParam::from(issuer),
            SqlParam::from(epoch),
            SqlParam::from(claim.correlation_id.as_str()),
            SqlParam::from(now_utc_ms),
            SqlParam::from(expires_at_utc_ms),
        ],
    )
    .await?;
    Ok(())
}

/// Removes expired JTI claims (`expires_at_utc_ms <= now_utc_ms`) for `org_id`.
pub async fn purge_expired_jti_claims(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    now_utc_ms: i64,
) -> Result<u64, ProblemDetails> {
    tx.execute(
        "DELETE FROM integ_sibling_jti_claim WHERE org_id = $1 AND expires_at_utc_ms <= $2",
        vec![SqlParam::from(org_id.as_str()), SqlParam::from(now_utc_ms)],
    )
    .await
}
