//! Generic Dual-DB SQL repository helpers over [`DualDbSqlTx`].

use aifina_core::{OrgId, ProblemDetails, TaxId};
use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};

use crate::adapters::events::{CommittedQuoteAmounts, CommittedRuleTerms, read_committed_quote};
use crate::domain::pack::PackData;
use std::collections::BTreeMap;

/// Fluent bind-argument builder for [`DualDbSqlTx`] queries and commands.
#[derive(Default)]
pub struct SqlArgs(pub Vec<SqlParam>);

impl SqlArgs {
    /// Appends multiple text parameters.
    pub fn ts(mut self, xs: &[&str]) -> Self {
        self.0
            .extend(xs.iter().map(|&s| SqlParam::Text(s.to_owned())));
        self
    }

    /// Appends multiple integer parameters.
    pub fn is(mut self, xs: &[i64]) -> Self {
        self.0.extend(xs.iter().map(|&v| SqlParam::Int(v)));
        self
    }

    /// Appends a single text parameter.
    pub fn t(mut self, s: impl Into<String>) -> Self {
        self.0.push(SqlParam::Text(s.into()));
        self
    }

    /// Appends an optional owned text parameter.
    pub fn ot(mut self, s: Option<String>) -> Self {
        self.0.push(SqlParam::OptText(s));
        self
    }

    /// Appends an optional borrowed text parameter.
    pub fn ots(mut self, s: Option<&str>) -> Self {
        self.0.push(SqlParam::OptText(s.map(ToOwned::to_owned)));
        self
    }

    /// Appends a single integer parameter.
    pub fn i(mut self, v: i64) -> Self {
        self.0.push(SqlParam::Int(v));
        self
    }

    /// Appends an optional integer parameter.
    pub fn oi(mut self, v: Option<i64>) -> Self {
        self.0.push(SqlParam::OptInt(v));
        self
    }

    /// Appends a boolean parameter.
    pub fn b(mut self, v: bool) -> Self {
        self.0.push(SqlParam::Bool(v));
        self
    }
}

/// Fetches at most one [`SqlRow`] over [`DualDbSqlTx`], failing with `500` if multiple match.
pub async fn fetch_opt(
    db: &mut impl DualDbSqlTx,
    sql: &'static str,
    args: Vec<SqlParam>,
) -> Result<Option<SqlRow>, ProblemDetails> {
    let mut rows = db.query_rows(sql, args).await?;
    match rows.len() {
        0 => Ok(None),
        1 => Ok(rows.pop()),
        _ => Err(
            ProblemDetails::from_code("aifina.tax.storage_error", "expected at most one row")
                .with_status(500),
        ),
    }
}

/// Fetches exactly one [`SqlRow`] over [`DualDbSqlTx`], failing with `missing_msg` (`404`) if absent.
pub async fn fetch_one(
    db: &mut impl DualDbSqlTx,
    sql: &'static str,
    args: Vec<SqlParam>,
    missing_msg: &'static str,
) -> Result<SqlRow, ProblemDetails> {
    fetch_opt(db, sql, args).await?.ok_or_else(|| {
        ProblemDetails::from_code("aifina.tax.not_found", missing_msg).with_status(404)
    })
}

/// Returns `true` if `event_id` has a committed `REVERSED` counter-event in `tax_event`.
pub async fn has_reversed_event(
    db: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    event_id: &TaxId,
) -> Result<bool, ProblemDetails> {
    let row = fetch_opt(
        db,
        "SELECT id FROM tax_event WHERE org_id=$1 AND reverses_event_id=$2 AND event_status='REVERSED'",
        SqlArgs::default()
            .ts(&[org_id.as_str(), event_id.as_str()])
            .0,
    )
    .await?;
    Ok(row.is_some())
}

/// Loads the active [`PackData`] for `pack_id` (or `None` if no active install exists) over [`DualDbSqlTx`].
pub async fn load_active_pack_data(
    db: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    pack_id: &str,
) -> Result<Option<PackData>, ProblemDetails> {
    let Some(row) = fetch_opt(
        db,
        "SELECT payload_jcs FROM tax_pack_install WHERE org_id=$1 AND pack_id=$2 AND status='ACTIVE' ORDER BY activated_at_ms DESC LIMIT 1",
        SqlArgs::default().ts(&[org_id.as_str(), pack_id]).0,
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row.text("payload_jcs")?;
    let data: PackData = serde_json::from_str(raw).map_err(|e| {
        ProblemDetails::from_code("aifina.tax.invalid_pack_data", e.to_string()).with_status(422)
    })?;
    Ok(Some(data))
}

/// Parses the committed rule map and [`CommittedQuoteAmounts`] from a `tax_event` [`SqlRow`].
pub fn decode_committed_quote(
    row: &SqlRow,
) -> Result<(BTreeMap<TaxId, CommittedRuleTerms>, CommittedQuoteAmounts), ProblemDetails> {
    read_committed_quote(row.text("context_snapshot_jcs")?)
}
