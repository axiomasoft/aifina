//! Driver-agnostic Dual-DB SQL storage helpers over [`DualDbSqlTx`] for `bank_connection`
//! OAuth refresh lease fencing and organization-scoped banking persistence.

use aifina_core::{
    PaymentId, ProblemDetails, TenantCtx, canonicalize_jcs_string, canonicalize_jcs_value,
};
use aifina_ports::{DualDbSqlTx, SqlParam, SqlRow};
use serde::Serialize;

use crate::domain::{RefreshDecision, RefreshLease, SecretRef};
use crate::oauth_fencing::OAuthRefreshFencingCoordinator;

/// Maximum bind-parameter chunk size for `IN (...)` queries across PostgreSQL and SQLite.
pub const ID_CHUNK_SIZE: usize = 256;

/// Canonical 422 error for invalid banking requests or unavailable connections.
#[must_use]
pub fn invalid_request(_err: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code(
        "axioma.bank.invalid_request",
        "invalid bank request or unavailable connection",
    )
    .with_status(422)
}

/// Encodes any serializable payload as canonical RFC 8785 JCS text.
pub fn encode_jcs(value: &impl Serialize) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(value).map_err(invalid_request)
}

/// Encodes a JSON value as canonical RFC 8785 JCS text.
pub fn encode_jcs_value(value: &serde_json::Value) -> Result<String, ProblemDetails> {
    canonicalize_jcs_value(value).map_err(invalid_request)
}

/// Executes a query expected to return at most one row.
pub async fn optional_row(
    db: &mut impl DualDbSqlTx,
    sql: &str,
    args: Vec<SqlParam>,
) -> Result<Option<SqlRow>, ProblemDetails> {
    Ok(db.query_rows(sql, args).await?.pop())
}

/// Appends positional `$N` markers for `ids` into `args` and returns the comma-separated list.
pub fn bind_ids<'a>(args: &mut Vec<SqlParam>, ids: impl Iterator<Item = &'a str>) -> String {
    use std::fmt::Write;
    let mut markers = String::new();
    for id in ids {
        if !markers.is_empty() {
            markers.push(',');
        }
        args.push(id.into());
        let _ = write!(markers, "${}", args.len());
    }
    markers
}

/// Enforces organization-wide visibility (`"*"`) for bank connection and statement operations.
pub fn require_full_org_scope(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "organization-wide bank scope required",
        )
        .with_status(403));
    }
    Ok(())
}

/// Verifies both full organization visibility and tenant-org ownership inside `db`.
pub async fn verify_org_bank_scope(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
) -> Result<(), ProblemDetails> {
    require_full_org_scope(ctx)?;
    db.verify_org(ctx).await
}

/// Connection metadata projection exposing zero vault secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BankConnectionSummary {
    /// Connection identifier.
    pub id: PaymentId,
    /// Registered bank provider code.
    pub provider_code: String,
    /// Current token generation counter.
    pub token_generation: u64,
    /// Whether an OAuth refresh lease is currently active.
    pub refresh_lease_active: bool,
}

/// Lists registered bank connections for `ctx.org_id` without exposing credential references.
pub async fn list_connections(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
) -> Result<Vec<BankConnectionSummary>, ProblemDetails> {
    verify_org_bank_scope(db, ctx).await?;
    let rows = db
        .query_rows(
            "SELECT id, provider_code, token_generation, refresh_lease_active
             FROM bank_connection
             WHERE org_id = $1
             ORDER BY id",
            vec![ctx.org_id.as_str().into()],
        )
        .await?;
    rows.into_iter()
        .map(|row| {
            let gen_i64 = row.i("token_generation")?;
            Ok(BankConnectionSummary {
                id: row.text("id")?.parse().map_err(invalid_request)?,
                provider_code: row.s("provider_code")?,
                token_generation: u64::try_from(gen_i64).map_err(invalid_request)?,
                refresh_lease_active: row.b("refresh_lease_active")?,
            })
        })
        .collect()
}

/// Attempts to acquire an exclusive single-writer OAuth refresh lease on `bank_connection`.
/// Returns `Some(updated_lease)` when this worker won the CAS fence and must exchange tokens.
pub async fn try_acquire_refresh_lease(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    holder_id: &str,
    lease_ttl_ms: i64,
    now_ms: i64,
    http_status: Option<u16>,
) -> Result<Option<RefreshLease>, ProblemDetails> {
    verify_org_bank_scope(db, ctx).await?;
    let sql = "SELECT token_generation, refresh_lease_seq, token_expires_at_ms,
                      refresh_lease_active, refresh_lease_expires_at_ms
               FROM bank_connection
               WHERE org_id = $1 AND id = $2";
    let Some(row) = optional_row(
        db,
        sql,
        vec![ctx.org_id.as_str().into(), connection_id.as_str().into()],
    )
    .await?
    else {
        return Err(invalid_request("unknown bank connection"));
    };
    let generation = u64::try_from(row.i("token_generation")?).map_err(invalid_request)?;
    let seq = u64::try_from(row.i("refresh_lease_seq")?).map_err(invalid_request)?;
    let expires_at_ms = row.i("token_expires_at_ms")?;
    let lease_active = row.b("refresh_lease_active")?;
    let lease_expires_at_ms = row.oi("refresh_lease_expires_at_ms")?.unwrap_or(0);
    if lease_active && lease_expires_at_ms > now_ms {
        return Ok(None);
    }
    let current = RefreshLease {
        expected_generation: generation,
        fencing_token_seq: seq,
    };
    if OAuthRefreshFencingCoordinator::after_lease(
        current,
        generation,
        expires_at_ms,
        now_ms,
        http_status,
    ) != RefreshDecision::Refresh
    {
        return Ok(None);
    }
    let lease_until = now_ms
        .checked_add(lease_ttl_ms)
        .ok_or_else(|| invalid_request("lease clock overflow"))?;
    let gen_i64 = i64::try_from(generation).map_err(invalid_request)?;
    let seq_i64 = i64::try_from(seq).map_err(invalid_request)?;
    let updated = db
        .execute(
            "UPDATE bank_connection
             SET refresh_lease_active = TRUE,
                 refresh_lease_seq = refresh_lease_seq + 1,
                 refresh_lease_holder = $5,
                 refresh_lease_expires_at_ms = $6
             WHERE org_id = $1 AND id = $2
               AND token_generation = $3 AND refresh_lease_seq = $4
               AND (NOT refresh_lease_active OR COALESCE(refresh_lease_expires_at_ms, 0) <= $7)",
            vec![
                ctx.org_id.as_str().into(),
                connection_id.as_str().into(),
                gen_i64.into(),
                seq_i64.into(),
                holder_id.into(),
                lease_until.into(),
                now_ms.into(),
            ],
        )
        .await?;
    if updated != 1 {
        return Ok(None);
    }
    Ok(Some(RefreshLease {
        expected_generation: generation,
        fencing_token_seq: seq + 1,
    }))
}

/// Atomically commits rotated OAuth credentials iff `lease` still matches `bank_connection`.
pub async fn commit_rotated_secret(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    lease: RefreshLease,
    new_secret: &SecretRef,
    new_expires_at_ms: i64,
    now_ms: i64,
) -> Result<bool, ProblemDetails> {
    verify_org_bank_scope(db, ctx).await?;
    if new_expires_at_ms <= now_ms {
        return Err(invalid_request("rotated credential already expired"));
    }
    let gen_i64 = i64::try_from(lease.expected_generation).map_err(invalid_request)?;
    let seq_i64 = i64::try_from(lease.fencing_token_seq).map_err(invalid_request)?;
    let updated = db
        .execute(
            "UPDATE bank_connection
             SET token_generation = token_generation + 1,
                 refresh_lease_active = FALSE,
                 refresh_lease_holder = NULL,
                 refresh_lease_expires_at_ms = NULL,
                 vault_secret_ref = $5,
                 token_expires_at_ms = $6
             WHERE org_id = $1 AND id = $2
               AND token_generation = $3 AND refresh_lease_seq = $4
               AND refresh_lease_active = TRUE",
            vec![
                ctx.org_id.as_str().into(),
                connection_id.as_str().into(),
                gen_i64.into(),
                seq_i64.into(),
                new_secret.as_str().into(),
                new_expires_at_ms.into(),
            ],
        )
        .await?;
    Ok(updated == 1)
}
