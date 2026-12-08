//! Narrow parameterized commands and named row decoding.
use crate::ports::{Param, TaxStorePort};
use aifina_core::ProblemDetails;
use std::collections::BTreeMap;

/// Storage failure translated to the same status on both hosts.
pub fn failure(detail: impl ToString) -> ProblemDetails {
    let s = detail.to_string();
    let (code, status) = if s.contains("period_locked") {
        ("aifina.tax.period_locked", 409)
    } else if s.contains("UNIQUE") || s.contains("duplicate key") {
        ("aifina.tax.conflict", 409)
    } else {
        ("aifina.tax.storage_error", 500)
    };
    ProblemDetails::from_code(code, s).with_status(status)
}
pub(super) fn missing(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_context", detail.to_string()).with_status(422)
}
pub(super) type Row = BTreeMap<String, String>;
pub(super) fn field<'a>(row: &'a Row, key: &str) -> Result<&'a str, ProblemDetails> {
    row.get(key).map(String::as_str).ok_or_else(|| missing(key))
}
pub(super) fn amount(row: &Row, key: &str) -> Result<i64, ProblemDetails> {
    field(row, key)?.parse().map_err(missing)
}
pub(super) async fn one(
    db: &mut impl TaxStorePort,
    sql: &str,
    args: Vec<Param>,
) -> Result<Row, ProblemDetails> {
    let mut rows = db.rows(sql, args).await?;
    if rows.len() != 1 {
        return Err(missing("expected one scoped tax record"));
    }
    rows.pop().ok_or_else(|| missing("record absent"))
}
/// The column names and table are constants supplied by the adapter. Values are always bound.
pub(super) async fn insert(
    db: &mut impl TaxStorePort,
    table: &'static str,
    fields: Vec<(&'static str, Param)>,
) -> Result<(), ProblemDetails> {
    let names = fields
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(",");
    let params = fields
        .iter()
        .enumerate()
        .map(|(i, (_, p))| {
            let n = i + 1;
            if matches!(p, Param::Json(_)) {
                format!("json(CAST(${n} AS TEXT))")
            } else {
                format!("${n}")
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("INSERT INTO {table} ({names}) VALUES ({params})");
    db.execute(&sql, fields.into_iter().map(|(_, v)| v).collect())
        .await?;
    Ok(())
}
