//! Typed logical plans for implementations of [`aifina_ports::cqrs::SemanticQuery`].
//! Adapters return the last emitted row's key in [`aifina_ports::cqrs::QueryPage::next_cursor`]
//! when a further row exists.
use aifina_core::{
    BusinessDate, DateRange, MoneyError, PrefixedUlid, RationalRate, RoundingMode,
    apply_rational_rate, canonicalize_jcs_bytes,
};
use aifina_ports::cqrs::QueryRequest;

/// A query needs an inclusive date interval unless the caller has cross-period access.
pub const ERR_QUERY_PERIOD_SCOPE_REQUIRED: &str = "ERR_QUERY_PERIOD_SCOPE_REQUIRED";

/// Server-verified period access supplied to the planner independently of request filters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeriodAccess {
    /// An explicit period is mandatory.
    Scoped,
    /// The caller holds `UNSCOPED_CROSS_PERIOD`.
    UnscopedCrossPeriod,
}

/// Journal measure channel selected before aggregation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountingLayer {
    /// Book accounting.
    Bu,
    /// Tax accounting.
    Nu,
    /// Permanent differences.
    Pr,
    /// Temporary differences.
    Vr,
    /// Reconciliation control.
    Check,
    /// Physical quantities.
    Qty,
    /// Transaction currency.
    Cur,
}

impl AccountingLayer {
    /// Canonical channel key used by the report definition.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bu => "BU",
            Self::Nu => "NU",
            Self::Pr => "PR",
            Self::Vr => "VR",
            Self::Check => "CHECK",
            Self::Qty => "QTY",
            Self::Cur => "CUR",
        }
    }
}

/// Typed aggregation operation. Rates are applied after aggregating the operands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Metric {
    /// Sum over the selected period.
    Simple,
    /// Running sum through each ordered period.
    Cumulative,
    /// Divide aggregated numerator by aggregated denominator with explicit rounding.
    Ratio(RoundingMode),
    /// Scale the grouped measure by an exact rational factor.
    Derived(RationalRate, RoundingMode),
    /// Expand and bifurcate settlement balances before parent aggregation.
    PeriodBalance,
}

impl Metric {
    /// Evaluates a ratio of two group totals or a derived measure from its base total.
    pub fn evaluate_rate(self, base: i64, denominator: i64) -> Result<i64, &'static str> {
        let (rate, rounding) = match self {
            Self::Ratio(mode) => (RationalRate::new(1, denominator), mode),
            Self::Derived(rate, mode) => (Ok(rate), mode),
            _ => return Err("ERR_QUERY_METRIC_NOT_RATE"),
        };
        apply_rational_rate(base, rate.map_err(rate_error)?, rounding).map_err(rate_error)
    }
}

fn rate_error(error: MoneyError) -> &'static str {
    match error {
        MoneyError::NonPositiveDenominator(_) => "ERR_QUERY_DENOMINATOR",
        _ => "ERR_QUERY_OVERFLOW",
    }
}

/// Lexicographic keyset order, with the full identifier breaking ties on the sort key.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct KeysetCursor {
    /// Bytewise ordered sort value.
    pub sort_key: String,
    /// Stable row identifier.
    pub ulid: PrefixedUlid,
}

impl KeysetCursor {
    /// Transport token for `QueryPage.next_cursor`; only the last separator is structural.
    pub fn token(&self) -> String {
        format!("{}|{}", self.sort_key, self.ulid)
    }

    fn parse(token: &str) -> Result<Self, &'static str> {
        let (key, id) = token.rsplit_once('|').ok_or("ERR_QUERY_CURSOR")?;
        Ok(Self {
            sort_key: key.to_owned(),
            ulid: PrefixedUlid::parse(id).map_err(|_| "ERR_QUERY_CURSOR")?,
        })
    }
}

/// A validated read plan consumed by storage adapters.
#[derive(Debug, Eq, PartialEq)]
pub struct SemanticQueryPlan {
    /// Inclusive interval or an authorized cross-period scan.
    pub period: Option<DateRange>,
    /// Measure channel resolved by the view definition.
    pub layer: AccountingLayer,
    /// Aggregation resolved by the view definition.
    pub metric: Metric,
    /// Strict lower bound in the plan's composite sort order.
    pub after: Option<KeysetCursor>,
    /// Page size from the CQRS request.
    pub limit: u32,
}

impl SemanticQueryPlan {
    /// Compiles a resolved view's metric and channel against the CQRS envelope.
    /// A supplied period must contain both ISO dates, even for privileged callers.
    pub fn compile(
        request: &QueryRequest,
        metric: Metric,
        layer: AccountingLayer,
        access: PeriodAccess,
    ) -> Result<Self, &'static str> {
        let period = match request.filters.get("period") {
            Some(value) => {
                let date = |key: &str| {
                    value
                        .get(key)
                        .and_then(|v| v.as_str())
                        .and_then(|s| BusinessDate::parse(s).ok())
                        .ok_or("ERR_QUERY_PERIOD")
                };
                Some(DateRange::new(date("start")?, date("end")?).map_err(|_| "ERR_QUERY_PERIOD")?)
            }
            None if access == PeriodAccess::Scoped => return Err(ERR_QUERY_PERIOD_SCOPE_REQUIRED),
            None => None,
        };
        if let Metric::Derived(rate, _) = metric {
            RationalRate::new(rate.num(), rate.den()).map_err(rate_error)?;
        }
        if request.limit == 0 {
            return Err("ERR_QUERY_PAGE_LIMIT");
        }
        Ok(Self {
            period,
            layer,
            metric,
            limit: request.limit,
            after: request
                .cursor
                .as_deref()
                .map(KeysetCursor::parse)
                .transpose()?,
        })
    }

    /// Classifies source facts by their role in period reports. Only a balance plan
    /// reads pre-period movements to establish the opening balance.
    pub fn classify_date(&self, day: BusinessDate) -> Option<PeriodInput> {
        match self.period {
            Some(period) if day > period.end() => None,
            Some(period) if day < period.start() => {
                (self.metric == Metric::PeriodBalance).then_some(PeriodInput::Opening)
            }
            _ => Some(PeriodInput::Movement),
        }
    }

    /// Whether a row is strictly beyond the supplied cursor, including ties on sort key.
    pub fn admits(&self, row: &KeysetCursor) -> bool {
        self.after.as_ref().is_none_or(|after| row > after)
    }
}

/// Role of an input fact relative to the requested reporting interval.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeriodInput {
    /// Contributes to the opening balance.
    Opening,
    /// Occurred inside the requested period.
    Movement,
}

/// Canonical bytes of a query envelope for transport or request identity.
pub fn canonical_request(request: &QueryRequest) -> Result<Vec<u8>, aifina_core::JcsError> {
    canonicalize_jcs_bytes(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analytics_smoke_planner_scope_cursor_rounding() -> Result<(), Box<dyn std::error::Error>> {
        let cursor = KeysetCursor {
            sort_key: "a|b".into(),
            ulid: PrefixedUlid::from_parts("doc", 0, 0, 1)?,
        };
        let mut req = QueryRequest {
            view_key: "analytics.turnover".into(),
            filters: Default::default(),
            cursor: Some(cursor.token()),
            limit: 2,
        };
        let rate = RationalRate::new(1, 2)?;
        let metric = Metric::Derived(rate, RoundingMode::HalfEven);
        let compile = |req: &QueryRequest, access| {
            SemanticQueryPlan::compile(req, metric, AccountingLayer::Bu, access)
        };
        assert_eq!(
            compile(&req, PeriodAccess::Scoped),
            Err(ERR_QUERY_PERIOD_SCOPE_REQUIRED)
        );
        assert!(
            compile(&req, PeriodAccess::UnscopedCrossPeriod)?
                .period
                .is_none()
        );
        req.filters["period"]["start"] = "2026-01-01".into();
        req.filters["period"]["end"] = "2026-01-31".into();
        let plan = compile(&req, PeriodAccess::Scoped)?;
        let prior = BusinessDate::parse("2025-12-31")?;
        assert_eq!(plan.classify_date(prior), None);
        let balance = SemanticQueryPlan::compile(
            &req,
            Metric::PeriodBalance,
            AccountingLayer::Bu,
            PeriodAccess::Scoped,
        )?;
        assert_eq!(balance.classify_date(prior), Some(PeriodInput::Opening));
        assert_eq!(
            balance.classify_date(BusinessDate::parse("2026-01-31")?),
            Some(PeriodInput::Movement)
        );
        assert_eq!(
            balance.classify_date(BusinessDate::parse("2026-02-01")?),
            None
        );
        assert!(!plan.admits(&cursor));
        assert!(plan.admits(&KeysetCursor {
            ulid: PrefixedUlid::from_parts("doc", 0, 0, 2)?,
            ..cursor
        }));
        assert_eq!(plan.metric.evaluate_rate(5, 1)?, 2);
        assert_eq!(
            Metric::Derived(rate, RoundingMode::HalfUp).evaluate_rate(5, 1)?,
            3
        );
        assert_eq!(
            Metric::Ratio(RoundingMode::Floor).evaluate_rate(5, 0),
            Err("ERR_QUERY_DENOMINATOR")
        );
        req.filters["period"]["end"] = "2025-01-01".into();
        assert_eq!(
            compile(&req, PeriodAccess::UnscopedCrossPeriod),
            Err("ERR_QUERY_PERIOD")
        );
        Ok(())
    }
}
