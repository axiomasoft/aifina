//! Storage contract for the book-accounting turnover view.
use crate::planner::{
    query_cost_guard::QueryCostGuard,
    semantic_query_v2::{
        AccountingLayer, ERR_QUERY_PERIOD_SCOPE_REQUIRED, KeysetCursor, Metric, PeriodAccess,
        SemanticQueryPlan,
    },
};
use aifina_core::{CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails};
use aifina_ports::{QueryPage, QueryRequest};
use serde::Deserialize;
use serde_json::json;

/// Registered SemanticQuery view.
pub const VIEW: &str = "analytics.turnover";

/// Validated, parameter-only SQL inputs.
pub struct Turnover {
    /// One book per report, to prevent double counting across books.
    pub book: String,
    /// Measure currency shared by every emitted row.
    pub currency: CurrencyCode,
    /// Inclusive ISO dates.
    pub start: String,
    /// Inclusive end date.
    pub end: String,
    /// Include account totals across dates in addition to the rollup hierarchy.
    pub cube: bool,
    sealed: bool,
    plan: SemanticQueryPlan,
}

/// An aggregate from either storage dialect in grouping-mask order.
pub type Group = (Option<String>, Option<String>, i32, i64, i64);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Filters {
    book_code: String,
    currency: CurrencyCode,
    #[serde(rename = "period")]
    _period: aifina_core::DateRange,
    grouping: Option<String>,
    partial_policy: Option<String>,
    #[serde(rename = "minWalLsn")]
    _lsn: Option<String>,
}

fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()).with_status(400)
}

/// Deployment ceiling for scan estimates and returned cells.
pub const COST: QueryCostGuard = QueryCostGuard {
    max_scan_rows: 1_000_000,
    max_cells: 5000,
};

/// Maps a rejected analytical plan to the shared client error.
pub fn cost_error(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.analytics.cost_ceiling_exceeded", e.to_string())
        .with_status(422)
}

impl Turnover {
    /// Compile the typed core plan and reject unsupported axes or scope modes.
    pub fn compile(q: &QueryRequest) -> Result<Self, ProblemDetails> {
        let plan = SemanticQueryPlan::compile(
            q,
            Metric::Simple,
            AccountingLayer::Bu,
            PeriodAccess::Scoped,
        )
        .map_err(|e| {
            if e == ERR_QUERY_PERIOD_SCOPE_REQUIRED {
                ProblemDetails::from_code("aifina.analytics.period_scope_required", e)
                    .with_status(400)
            } else {
                invalid(e)
            }
        })?;
        let f: Filters = serde_json::from_value(q.filters.clone()).map_err(invalid)?;
        if f.book_code.trim().is_empty() {
            return Err(invalid("bookCode required"));
        }
        let period = plan.period.ok_or_else(|| invalid("period required"))?;
        let cube = match f.grouping.as_deref().unwrap_or("rollup") {
            "rollup" => false,
            "cube" => true,
            _ => return Err(invalid("unknown grouping")),
        };
        let sealed = match f.partial_policy.as_deref().unwrap_or("reject_on_partial") {
            "reject_on_partial" => false,
            "sealed_contour_partial" => true,
            _ => return Err(invalid("unknown partialPolicy")),
        };
        Ok(Self {
            book: f.book_code,
            currency: f.currency,
            start: period.start().to_string(),
            end: period.end().to_string(),
            cube,
            sealed,
            plan,
        })
    }

    /// The cursor pins later pages to the committed prefix of the first page.
    pub fn horizon(&self, latest: i64) -> Result<i64, ProblemDetails> {
        let Some(after) = &self.plan.after else {
            return Ok(latest);
        };
        after
            .sort_key
            .split_once('/')
            .and_then(|(seq, _)| seq.parse().ok())
            .filter(|n| (0..=latest).contains(n))
            .ok_or_else(|| invalid("invalid pinned journal sequence"))
    }

    fn money(&self, minor: i64) -> Result<Money, ProblemDetails> {
        Money::new(minor, self.currency).map_err(|e| {
            ProblemDetails::from_code("aifina.analytics.minor_overflow", e.to_string())
                .with_status(409)
        })
    }

    /// Release only a threshold-checked balanced subtotal for an incomplete scope.
    pub fn partial_page(&self, amount: Option<i64>) -> Result<QueryPage, ProblemDetails> {
        if !self.sealed {
            return Err(ProblemDetails::from_code(
                "aifina.analytics.scope_partial_restricted",
                "ERR_SCOPE_PARTIAL_RESTRICTED",
            )
            .with_status(403));
        }
        let mut rows = Vec::new();
        if let Some(minor) = amount {
            let money = self.money(minor)?;
            rows.push(
                json!({"scope":"__SEALED__","grpMask":3,"turnoverDr":money,"turnoverCr":money}),
            );
        }
        Ok(QueryPage {
            data: json!({"rows":rows,"partialScope":true}),
            next_cursor: None,
        })
    }

    /// Emit grouped checked Money and a deterministic continuation within the same horizon.
    pub fn page(
        &self,
        org: &OrgId,
        horizon: i64,
        groups: Vec<Group>,
    ) -> Result<QueryPage, ProblemDetails> {
        COST.assess(groups.len() as u64, 1, 0).map_err(cost_error)?;
        let mut rows = Vec::new();
        let mut last = None;
        for (day, account, mask, dr, cr) in groups {
            let key = KeysetCursor {
                sort_key: format!("{horizon}/{mask}/{}", day.as_deref().unwrap_or("")),
                ulid: PrefixedUlid::parse(account.as_deref().unwrap_or(org.as_str()))
                    .map_err(invalid)?,
            };
            if !self.plan.admits(&key) {
                continue;
            }
            if rows.len() == self.plan.limit as usize {
                return Ok(QueryPage {
                    data: json!({"rows":rows,"partialScope":false}),
                    next_cursor: last,
                });
            }
            rows.push(json!({"period":day,"accountVersionId":account,"grpMask":mask,"turnoverDr":self.money(dr)?,"turnoverCr":self.money(cr)?}));
            last = Some(key.token());
        }
        Ok(QueryPage {
            data: json!({"rows":rows,"partialScope":false}),
            next_cursor: None,
        })
    }
}
