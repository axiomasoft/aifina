//! Present an authorized account card and its OSV footer at one committed watermark.
use crate::domain::grid_window::{
    GridCell, GridCursor, GridRow, GridSnapshot, GridWindowDto, GridWindowFields,
};
use aifina_core::{
    AccountId, CurrencyCode, DateRange, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney,
};
use aifina_ports::{QueryRequest, SemanticQuery};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Account card selection resolved by the form's report binding.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GridFilters {
    /// Accounting book.
    pub book_code: String,
    /// Functional currency.
    pub currency: CurrencyCode,
    /// Inclusive reporting interval.
    pub period: DateRange,
    /// Selected account.
    pub account_id: AccountId,
}

/// Bounded keyset read shared by HTTP and the native handle.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowRequest {
    /// Filter revision.
    pub query_epoch: u32,
    /// Active account and period.
    pub filters: GridFilters,
    /// Exclusive lower bound including its original watermark.
    pub cursor: Option<GridCursor>,
    /// Retains the first snapshot when revisiting a previously evicted page.
    pub pinned_watermark: Option<String>,
    /// Native uses 80, HTTP accepts 80 through 200.
    pub limit: u32,
}

fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.analytics.invalid_grid_window", e.to_string())
        .with_status(422)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    line_id: PrefixedUlid,
    sort_key: String,
    occurred_on: String,
    side: String,
    amount: WireMoney,
}

/// Execute both reads through the caller's semantic port and principal.
pub async fn fetch_window(
    port: &dyn SemanticQuery,
    ctx: &TenantCtx,
    request: &WindowRequest,
) -> Result<GridWindowDto, ProblemDetails> {
    if !(80..=200).contains(&request.limit) {
        return Err(invalid("window limit must be 80..200"));
    }
    let mut filters = serde_json::to_value(&request.filters).map_err(invalid)?;
    if let Some(pin) = &request.pinned_watermark {
        filters["pinnedWatermark"] = pin.as_str().into();
    }
    let detail = port
        .execute(
            ctx,
            QueryRequest {
                view_key: "reports.card".into(),
                filters: filters.clone(),
                limit: request.limit,
                cursor: request
                    .cursor
                    .as_ref()
                    .map(|k| format!("{}|{}", k.sort_key, k.ulid)),
            },
        )
        .await?;
    let pin = detail.data["pinnedWatermark"]
        .as_str()
        .ok_or_else(|| invalid("missing watermark"))?;
    filters["pinnedWatermark"] = pin.into();
    let totals = port
        .execute(
            ctx,
            QueryRequest {
                view_key: "reports.account_osv".into(),
                filters,
                limit: 2,
                cursor: None,
            },
        )
        .await?;
    if totals.data["pinnedWatermark"] != pin {
        return Err(invalid("footer watermark mismatch"));
    }
    let records: Vec<Detail> =
        serde_json::from_value(detail.data["rows"].clone()).map_err(invalid)?;
    let rows: Vec<_> = records
        .into_iter()
        .map(|r| GridRow {
            key: GridCursor {
                sort_key: r.sort_key,
                ulid: r.line_id,
            },
            cells: BTreeMap::from([
                ("date".into(), GridCell::Text(r.occurred_on)),
                (r.side, GridCell::Money(r.amount)),
            ]),
        })
        .collect();
    let cursor = match detail.next_cursor {
        None => None,
        Some(token) => Some(
            rows.last()
                .map(|r| &r.key)
                .filter(|k| token == format!("{}|{}", k.sort_key, k.ulid))
                .ok_or_else(|| invalid("invalid continuation"))?
                .clone(),
        ),
    };
    let footer = |row: &Value| -> Result<_, ProblemDetails> {
        [
            ("debit", "turnoverDr"),
            ("credit", "turnoverCr"),
            ("opening_dr", "openingDr"),
            ("opening_cr", "openingCr"),
            ("closing_dr", "closingDr"),
            ("closing_cr", "closingCr"),
        ]
        .into_iter()
        .map(|(key, field)| {
            Ok((
                key.into(),
                GridCell::Money(serde_json::from_value(row[field].clone()).map_err(invalid)?),
            ))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()
    };
    GridWindowFields {
        snapshot: GridSnapshot {
            query_epoch: request.query_epoch,
            pinned_watermark: pin.parse().map_err(invalid)?,
        },
        rows,
        cursor,
        pinned_footer_rows: totals.data["rows"]
            .as_array()
            .ok_or_else(|| invalid("missing footer"))?
            .iter()
            .map(footer)
            .collect::<Result<_, _>>()?,
    }
    .try_into()
    .map_err(invalid)
}
