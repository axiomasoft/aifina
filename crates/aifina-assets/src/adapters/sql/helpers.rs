//! Shared Dual-DB SQL helpers, batching, and org-policy lookups for asset adapters.
use crate::model::AssetError;
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::{DualDbSqlTx, SqlParam, SqlRow};
use std::fmt::Write;

pub(super) type Result<T> = std::result::Result<T, ProblemDetails>;

pub(super) const INSERT_OUTBOX: &str = "INSERT INTO sys_outbox
    (event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms)
    VALUES ($1,$2,$3,$4,$5,$6,$7)";

pub(super) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

pub(super) fn id(prefix: &str) -> Result<PrefixedUlid> {
    PrefixedUlid::generate(prefix).map_err(invalid)
}

pub(super) fn conflict(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.assets.overlap_violation", detail).with_status(409)
}

pub(super) fn locked() -> ProblemDetails {
    aifina_core::problem_from_code("aifina.ledger.period_closed", "asset period already closed")
        .with_status(409)
}

pub(super) fn domain(e: AssetError) -> ProblemDetails {
    match e {
        AssetError::Overlap(_) => conflict("OverlapViolation"),
        AssetError::PeriodLocked => locked(),
        _ => invalid(format!("{e:?}")),
    }
}

pub(super) fn full_scope(ctx: &TenantCtx) -> Result<()> {
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "organization-wide asset scope required",
        )
        .with_status(403));
    }
    Ok(())
}

pub(super) fn text<'a>(row: &'a SqlRow, col: &str) -> Result<&'a str> {
    row.text(col).map_err(|_| invalid(col))
}

pub(super) async fn statutory_book(db: &mut impl DualDbSqlTx, org: &str) -> Result<String> {
    let rows = db
        .query_rows(
            "SELECT value FROM org_setting WHERE org_id=$1 AND key='ledger.statutory_book' LIMIT 1",
            vec![org.into()],
        )
        .await?;
    if let Some(row) = rows.first()
        && let Some(book) = row.os("value")?
        && !book.trim().is_empty()
    {
        return Ok(book);
    }
    Ok(BookScope::Rsbu.as_str().to_owned())
}

/// Group fixed-width parameter rows below the shared SQLite/PostgreSQL bind limit.
pub(super) fn value_batches<const N: usize>(
    mut rows: impl Iterator<Item = Result<[SqlParam; N]>>,
) -> impl Iterator<Item = Result<(String, Vec<SqlParam>)>> {
    const { assert!(N > 0 && N <= 999) };
    std::iter::from_fn(move || {
        let mut values = String::new();
        let mut args = Vec::new();
        for row in rows.by_ref().take(999 / N) {
            let row = match row {
                Ok(row) => row,
                Err(error) => return Some(Err(error)),
            };
            if !args.is_empty() {
                values.push(',');
            }
            values.push('(');
            for (column, param) in row.into_iter().enumerate() {
                if column != 0 {
                    values.push(',');
                }
                args.push(param);
                let _ = write!(values, "${}", args.len());
            }
            values.push(')');
        }
        (!args.is_empty()).then_some(Ok((values, args)))
    })
}
