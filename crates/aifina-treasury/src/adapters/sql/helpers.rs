//! Shared Dual-DB SQL helpers for treasury adapters.
use aifina_core::{
    Money, ProblemDetails, TenantCtx, canonicalize_jcs_string, canonicalize_jcs_value,
};
use aifina_ports::{DualDbSqlTx, SqlParam, SqlRow};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write;

pub(crate) const ID_CHUNK: usize = 450;
pub(crate) type Row = BTreeMap<String, String>;

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

pub(crate) fn inaccessible() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "Treasury resource outside authorized scope",
    )
    .with_status(403)
}

pub(crate) fn encode<T: Serialize>(value: &T) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(value).map_err(invalid)
}

pub(crate) fn encode_value(value: &Value) -> Result<String, ProblemDetails> {
    canonicalize_jcs_value(value).map_err(invalid)
}

pub(crate) fn full_scope(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "organization-wide bank scope required",
        )
        .with_status(403));
    }
    Ok(())
}

pub(crate) async fn scope(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
) -> Result<(), ProblemDetails> {
    full_scope(ctx)?;
    db.verify_org(ctx).await
}

pub(crate) async fn query_text_rows(
    db: &mut impl DualDbSqlTx,
    sql: &str,
    args: Vec<SqlParam>,
) -> Result<Vec<Row>, ProblemDetails> {
    Ok(db
        .query_rows(sql, args)
        .await?
        .into_iter()
        .map(|r| r.to_text_map())
        .collect())
}

pub(crate) async fn optional_row(
    db: &mut impl DualDbSqlTx,
    sql: &str,
    args: Vec<SqlParam>,
) -> Result<Option<SqlRow>, ProblemDetails> {
    Ok(db.query_rows(sql, args).await?.pop())
}

pub(crate) fn bind_ids<'a>(args: &mut Vec<SqlParam>, ids: impl Iterator<Item = &'a str>) -> String {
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

pub(crate) fn field<'a>(row: &'a Row, key: &str) -> Result<&'a str, ProblemDetails> {
    row.get(key)
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("Missing treasury field {key}")))
}

pub(crate) fn parsed<T: std::str::FromStr>(row: &Row, key: &str) -> Result<T, ProblemDetails>
where
    T::Err: std::fmt::Display,
{
    field(row, key)?.parse().map_err(invalid)
}

pub(crate) fn money(row: &Row, key: &str) -> Result<Money, ProblemDetails> {
    Money::new(parsed(row, key)?, parsed(row, "currency_code")?).map_err(invalid)
}
