//! Exact rational, AI-free logistics expense variance evaluation and reconciliation.
use aifina_core::{BusinessDate, CurrencyCode, OrgId, ProblemDetails, WireMoney};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// One primary source row backing a logistics period total.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogisticsSourceRow {
    /// Stable unique row/document identifier within the period.
    pub id: String,
    /// Counterparty display label.
    pub counterparty: String,
    /// Economic date of the row; must lie within `[period.start_day, period.end_day]`.
    pub day: BusinessDate,
    /// Exact row amount in minor units and ISO 4217 currency.
    pub amount: WireMoney,
    /// Optional direction scope ID backing this row (server-filtered when scoped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction_id: Option<String>,
}

/// One period snapshot containing reported logistics expense, optional revenue denominator,
/// and the backing source rows.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogisticsPeriodSnapshot {
    /// Stable period key (e.g. `w49`).
    pub id: String,
    /// Localized period label.
    pub label: String,
    /// Inclusive period start date.
    pub start_day: BusinessDate,
    /// Inclusive period end date.
    pub end_day: BusinessDate,
    /// Total logistics expense for the period.
    pub expense: WireMoney,
    /// Optional revenue denominator; missing or non-positive revenue makes share unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue: Option<WireMoney>,
    /// Source rows reconciled against `expense`.
    #[serde(default)]
    pub rows: Vec<LogisticsSourceRow>,
}

/// Requested period filter echoed to verify returned snapshots match the query.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogisticsPeriodFilter {
    /// Requested inclusive base period start date.
    pub base_start: BusinessDate,
    /// Requested inclusive base period end date.
    pub base_end: BusinessDate,
    /// Requested inclusive current period start date.
    pub current_start: BusinessDate,
    /// Requested inclusive current period end date.
    pub current_end: BusinessDate,
}

/// Request payload accepted by `POST /api/v1/analytics/logistics-variance`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogisticsVarianceRequest {
    /// Alert identifier.
    pub id: String,
    /// Organization owning the compared periods (must match authenticated tenant context).
    pub org_id: OrgId,
    /// Source basis identifier; must be non-empty.
    pub basis_ref: String,
    /// Expense category key (default `logistics`).
    #[serde(default = "default_category")]
    pub category_key: String,
    /// Reporting currency shared by all amounts.
    pub currency: CurrencyCode,
    /// Localized alert heading.
    #[serde(default = "default_title")]
    pub title: String,
    /// Base comparison period snapshot.
    pub base_period: LogisticsPeriodSnapshot,
    /// Current comparison period snapshot.
    pub current_period: LogisticsPeriodSnapshot,
    /// Optional requested dates that must match `base_period` and `current_period`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_period: Option<LogisticsPeriodFilter>,
}

fn default_category() -> String {
    "logistics".into()
}

fn default_title() -> String {
    "Изменение расходов на логистику".into()
}

/// Explicit share evaluation keeping exact rational ratio distinct from rounded display text.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareEvaluation {
    /// False whenever revenue denominator is missing, non-positive or mismatched in currency.
    pub known: bool,
    /// Exact rational numerator (`expense_minor`), present only when `known == true`.
    pub exact_num: Option<String>,
    /// Exact rational denominator (`revenue_minor`), present only when `known == true`.
    pub exact_den: Option<String>,
    /// Rounded basis points (`HALF_UP`), used strictly for display — never for equality checks.
    pub basis_points: Option<String>,
    /// Explicit rounding mode applied to `basis_points` and `display`.
    pub rounding_mode: &'static str,
    /// Formatted display string (e.g. `"10%"`, `"10,25%"`, or `"неизвестна"`).
    pub display: String,
    /// Reason when share is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Period row reconciliation result verifying sums, date bounds, and unique row IDs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodReconciliation {
    /// True only when sum matches expense AND no row is outside period OR duplicated.
    pub matches: bool,
    /// Exact sum of source rows in the period currency.
    pub rows_sum: WireMoney,
    /// Exact difference `expense - rows_sum`.
    pub difference: WireMoney,
    /// Row IDs whose `day` falls outside `[start_day, end_day]`.
    pub out_of_period_row_ids: Vec<String>,
    /// Duplicate row IDs detected inside the period.
    pub duplicate_row_ids: Vec<String>,
}

/// Server-computed response for `POST /api/v1/analytics/logistics-variance`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogisticsVarianceResponse {
    /// Alert identifier.
    pub id: String,
    /// Trusted authenticated organization ID.
    pub org_id: OrgId,
    /// Verified basis reference.
    pub basis_ref: String,
    /// Category key.
    pub category_key: String,
    /// Reporting currency.
    pub currency: CurrencyCode,
    /// Alert heading.
    pub title: String,
    /// Base period snapshot.
    pub base_period: LogisticsPeriodSnapshot,
    /// Current period snapshot.
    pub current_period: LogisticsPeriodSnapshot,
    /// Authoritative comparison evaluation.
    pub comparison: LogisticsComparisonResult,
}

/// Result of comparing two logistics periods on the server without AI.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "comparable", rename_all = "camelCase")]
pub enum LogisticsComparisonResult {
    /// Comparison refused because periods, basis, org or currency are invalid/incomparable.
    #[serde(rename = "false")]
    Incomparable {
        /// Machine-readable reason code.
        reason_code: &'static str,
        /// Localized user-facing explanation.
        message: String,
        /// Inclusive base period days when valid.
        base_days: Option<i64>,
        /// Inclusive current period days when valid.
        current_days: Option<i64>,
    },
    /// Comparable equal-length periods evaluated using exact `i128` rational arithmetic.
    #[serde(rename = "true")]
    Comparable {
        /// Shared reporting currency.
        currency: CurrencyCode,
        /// Inclusive length in calendar days of both periods.
        duration_days: i64,
        /// Exact `current.expense - base.expense`.
        expense_delta: WireMoney,
        /// Base period share evaluation.
        base_share: Box<ShareEvaluation>,
        /// Current period share evaluation.
        current_share: Box<ShareEvaluation>,
        /// True iff exact rational ratios `base_exp/base_rev == curr_exp/curr_rev`.
        exact_share_equal: Option<bool>,
        /// True iff rounded display strings/basis points coincide.
        rounded_display_equal: Option<bool>,
        /// True iff exact rational share changed (`!exact_share_equal`).
        share_changed: Option<bool>,
        /// Base period source-row reconciliation.
        base_reconciliation: PeriodReconciliation,
        /// Current period source-row reconciliation.
        current_reconciliation: PeriodReconciliation,
        /// Always false: trend coincidence never proves causality.
        causal_claim_allowed: bool,
        /// Explicit AI-free disclaimer.
        disclaimer: &'static str,
    },
}

fn inclusive_days(start: BusinessDate, end: BusinessDate) -> Option<i64> {
    if end < start {
        return None;
    }
    let span = start.inner().until(end.inner()).ok()?;
    Some(i64::from(span.get_days()) + 1)
}

fn unknown_share(reason: impl Into<String>) -> ShareEvaluation {
    ShareEvaluation {
        known: false,
        exact_num: None,
        exact_den: None,
        basis_points: None,
        rounding_mode: "HALF_UP",
        display: "неизвестна".into(),
        reason: Some(reason.into()),
    }
}

/// Compute exact rational share `(expense_minor, revenue_minor)` and display rounded bps (`HALF_UP`).
pub fn compute_share_of_revenue(expense: WireMoney, revenue: Option<WireMoney>) -> ShareEvaluation {
    let Some(rev) = revenue else {
        return unknown_share("Нет данных о выручке — доля не вычисляется.");
    };
    if expense.currency != rev.currency {
        return unknown_share("Валюта расходов и выручки не совпадает — доля не вычисляется.");
    }
    let denom = i128::from(rev.minor);
    if denom < 0 {
        return unknown_share("Отрицательная выручка — доля не вычисляется.");
    }
    if denom == 0 {
        return unknown_share("Выручка равна нулю — деление на ноль запрещено.");
    }
    let exp = i128::from(expense.minor);
    let numer = exp * 10_000_i128;
    let negative = numer < 0;
    let abs_numer = numer.unsigned_abs();
    let abs_denom = denom.unsigned_abs();
    let half = abs_denom / 2;
    let abs_bps = (abs_numer + half) / abs_denom;
    let signed_bps = if negative && abs_bps > 0 {
        -(abs_bps as i128)
    } else {
        abs_bps as i128
    };
    let whole = abs_bps / 100;
    let frac = abs_bps % 100;
    let sign = if negative && abs_bps > 0 { "−" } else { "" };
    let display = if frac == 0 {
        format!("{sign}{whole}%")
    } else {
        format!("{sign}{whole},{frac:02}%")
    };
    ShareEvaluation {
        known: true,
        exact_num: Some(exp.to_string()),
        exact_den: Some(denom.to_string()),
        basis_points: Some(signed_bps.to_string()),
        rounding_mode: "HALF_UP",
        display,
        reason: None,
    }
}

/// Verify source row currencies, date membership, uniqueness and exact sum against period expense.
pub fn reconcile_period_rows(
    period: &LogisticsPeriodSnapshot,
) -> Result<PeriodReconciliation, ProblemDetails> {
    let currency = period.expense.currency;
    let mut sum: i128 = 0;
    let mut seen = BTreeSet::new();
    let mut duplicate_row_ids = Vec::new();
    let mut out_of_period_row_ids = Vec::new();
    for row in &period.rows {
        let minor = row.amount.minor_in(currency).map_err(|e| {
            ProblemDetails::from_code("aifina.analytics.currency_mismatch", e.to_string())
                .with_status(422)
        })?;
        if !seen.insert(row.id.as_str()) {
            duplicate_row_ids.push(row.id.clone());
        }
        if row.day < period.start_day || row.day > period.end_day {
            out_of_period_row_ids.push(row.id.clone());
        }
        sum = sum.checked_add(i128::from(minor)).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.analytics.overflow",
                "Source rows sum overflows i128",
            )
            .with_status(422)
        })?;
    }
    let target = i128::from(period.expense.minor);
    let diff = target - sum;
    let sum_i64 = i64::try_from(sum).map_err(|_| {
        ProblemDetails::from_code("aifina.analytics.overflow", "Rows sum overflows i64")
            .with_status(422)
    })?;
    let diff_i64 = i64::try_from(diff).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.analytics.overflow",
            "Reconciliation difference overflows i64",
        )
        .with_status(422)
    })?;
    let matches = diff == 0 && out_of_period_row_ids.is_empty() && duplicate_row_ids.is_empty();
    Ok(PeriodReconciliation {
        matches,
        rows_sum: WireMoney::new(sum_i64, currency),
        difference: WireMoney::new(diff_i64, currency),
        out_of_period_row_ids,
        duplicate_row_ids,
    })
}

fn incomparable(
    reason_code: &'static str,
    message: impl Into<String>,
    base_days: Option<i64>,
    current_days: Option<i64>,
) -> LogisticsComparisonResult {
    LogisticsComparisonResult::Incomparable {
        reason_code,
        message: message.into(),
        base_days,
        current_days,
    }
}

/// Evaluate a logistics variance request strictly inside `expected_org_id`.
pub fn evaluate_logistics_variance(
    expected_org_id: &OrgId,
    req: LogisticsVarianceRequest,
) -> Result<LogisticsVarianceResponse, ProblemDetails> {
    if &req.org_id != expected_org_id {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "Logistics variance organization does not match authenticated context",
        )
        .with_status(403));
    }
    let basis_ref = req.basis_ref.trim().to_owned();
    let base_cur_ok = req.base_period.expense.currency == req.currency
        && req
            .base_period
            .revenue
            .is_none_or(|r| r.currency == req.currency);
    let curr_cur_ok = req.current_period.expense.currency == req.currency
        && req
            .current_period
            .revenue
            .is_none_or(|r| r.currency == req.currency);
    let comparison = if basis_ref.is_empty() {
        incomparable(
            "invalid_basis",
            "Не указано основание расчёта. Сравнение остановлено.",
            None,
            None,
        )
    } else if !base_cur_ok || !curr_cur_ok {
        incomparable(
            "currency_mismatch",
            "Валюты сравниваемых периодов различаются. Сравнение остановлено.",
            None,
            None,
        )
    } else if let Some(exp) = &req.expected_period
        && (exp.base_start != req.base_period.start_day
            || exp.base_end != req.base_period.end_day
            || exp.current_start != req.current_period.start_day
            || exp.current_end != req.current_period.end_day)
    {
        incomparable(
            "period_mismatch",
            "Полученные периоды не совпадают с запрошенными. Пересчёт остановлен.",
            None,
            None,
        )
    } else {
        let base_days = inclusive_days(req.base_period.start_day, req.base_period.end_day);
        let current_days = inclusive_days(req.current_period.start_day, req.current_period.end_day);
        match (base_days, current_days) {
            (None, _) | (_, None) => incomparable(
                "invalid_period",
                "Некорректные границы периода. Выберите корректные даты начала и окончания.",
                base_days,
                current_days,
            ),
            (Some(bd), Some(cd)) if req.current_period.start_day < req.base_period.start_day => {
                incomparable(
                    "inverted_period",
                    "Текущий период начинается раньше базового. Объяснение причины отключено — выберите сопоставимые периоды.",
                    Some(bd),
                    Some(cd),
                )
            }
            (Some(bd), Some(cd)) if bd != cd => incomparable(
                "unequal_duration",
                format!(
                    "Периоды несопоставимы по длительности ({bd} дн. vs {cd} дн.). Разница не объясняется причиной — выберите равные периоды."
                ),
                Some(bd),
                Some(cd),
            ),
            (Some(bd), Some(_)) => {
                let delta_minor = req
                    .current_period
                    .expense
                    .minor
                    .checked_sub(req.base_period.expense.minor)
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.analytics.overflow",
                            "Logistics expense delta overflows i64",
                        )
                        .with_status(422)
                    })?;
                let base_share =
                    compute_share_of_revenue(req.base_period.expense, req.base_period.revenue);
                let current_share = compute_share_of_revenue(
                    req.current_period.expense,
                    req.current_period.revenue,
                );
                let (exact_share_equal, rounded_display_equal, share_changed) = match (
                    req.base_period.revenue.filter(|r| r.minor > 0),
                    req.current_period.revenue.filter(|r| r.minor > 0),
                ) {
                    (Some(br), Some(cr)) if base_share.known && current_share.known => {
                        let lhs = i128::from(req.base_period.expense.minor) * i128::from(cr.minor);
                        let rhs =
                            i128::from(req.current_period.expense.minor) * i128::from(br.minor);
                        let exact_eq = lhs == rhs;
                        let rounded_eq = base_share.basis_points == current_share.basis_points;
                        (Some(exact_eq), Some(rounded_eq), Some(!exact_eq))
                    }
                    _ => (None, None, None),
                };
                let base_reconciliation = reconcile_period_rows(&req.base_period)?;
                let current_reconciliation = reconcile_period_rows(&req.current_period)?;
                LogisticsComparisonResult::Comparable {
                    currency: req.currency,
                    duration_days: bd,
                    expense_delta: WireMoney::new(delta_minor, req.currency),
                    base_share: Box::new(base_share),
                    current_share: Box::new(current_share),
                    exact_share_equal,
                    rounded_display_equal,
                    share_changed,
                    base_reconciliation,
                    current_reconciliation,
                    causal_claim_allowed: false,
                    disclaimer: "Совпадение трендов не доказывает причину. Сумма и доля в выручке рассчитаны отдельно без ИИ — сверьте исходные строки.",
                }
            }
        }
    };
    Ok(LogisticsVarianceResponse {
        id: req.id,
        org_id: req.org_id,
        basis_ref,
        category_key: req.category_key,
        currency: req.currency,
        title: req.title,
        base_period: req.base_period,
        current_period: req.current_period,
        comparison,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i16, m: i8, day: i8) -> BusinessDate {
        BusinessDate::new(y, m, day).expect("valid date")
    }

    fn rub(minor: i64) -> WireMoney {
        WireMoney::new(minor, CurrencyCode::RUB)
    }

    fn e14_req(org: &OrgId) -> LogisticsVarianceRequest {
        LogisticsVarianceRequest {
            id: "alert_w50".into(),
            org_id: org.clone(),
            basis_ref: "ledger.pnl.logistics.w49_w50".into(),
            category_key: "logistics".into(),
            currency: CurrencyCode::RUB,
            title: "Расходы на логистику выросли за неделю".into(),
            base_period: LogisticsPeriodSnapshot {
                id: "w49".into(),
                label: "Неделя 49".into(),
                start_day: d(2026, 12, 7),
                end_day: d(2026, 12, 13),
                expense: rub(2_000_000),
                revenue: Some(rub(20_000_000)),
                rows: vec![
                    LogisticsSourceRow {
                        id: "doc_101".into(),
                        counterparty: "ООО «ТрансСевер»".into(),
                        day: d(2026, 12, 9),
                        amount: rub(1_200_000),
                    },
                    LogisticsSourceRow {
                        id: "doc_102".into(),
                        counterparty: "ИП Доставка".into(),
                        day: d(2026, 12, 12),
                        amount: rub(800_000),
                    },
                ],
            },
            current_period: LogisticsPeriodSnapshot {
                id: "w50".into(),
                label: "Неделя 50".into(),
                start_day: d(2026, 12, 14),
                end_day: d(2026, 12, 20),
                expense: rub(3_000_000),
                revenue: Some(rub(30_000_000)),
                rows: vec![
                    LogisticsSourceRow {
                        id: "doc_201".into(),
                        counterparty: "ООО «ТрансСевер»".into(),
                        day: d(2026, 12, 16),
                        amount: rub(1_800_000),
                    },
                    LogisticsSourceRow {
                        id: "doc_202".into(),
                        counterparty: "ИП Доставка".into(),
                        day: d(2026, 12, 19),
                        amount: rub(1_200_000),
                    },
                ],
            },
            expected_period: None,
        }
    }

    #[test]
    fn e14_and_exact_vs_rounded_share_equality() {
        let org = OrgId::from_parts(1, 0, 1);
        let resp = evaluate_logistics_variance(&org, e14_req(&org)).expect("e14 ok");
        match resp.comparison {
            LogisticsComparisonResult::Comparable {
                expense_delta,
                base_share,
                current_share,
                exact_share_equal,
                rounded_display_equal,
                share_changed,
                base_reconciliation,
                current_reconciliation,
                causal_claim_allowed,
                ..
            } => {
                assert_eq!(expense_delta.minor, 1_000_000);
                assert_eq!(base_share.display, "10%");
                assert_eq!(current_share.display, "10%");
                assert_eq!(exact_share_equal, Some(true));
                assert_eq!(rounded_display_equal, Some(true));
                assert_eq!(share_changed, Some(false));
                assert!(base_reconciliation.matches);
                assert!(current_reconciliation.matches);
                assert!(!causal_claim_allowed);
            }
            LogisticsComparisonResult::Incomparable { .. } => panic!("expected comparable"),
        }

        // Reviewer counterexample: 10000/100000 (10%) vs 10004/100000 (10.004%, rounded 10%).
        let mut subtle = e14_req(&org);
        subtle.base_period.expense = rub(10_000);
        subtle.base_period.revenue = Some(rub(100_000));
        subtle.current_period.expense = rub(10_004);
        subtle.current_period.revenue = Some(rub(100_000));
        let subtle_resp = evaluate_logistics_variance(&org, subtle).expect("subtle ok");
        match subtle_resp.comparison {
            LogisticsComparisonResult::Comparable {
                base_share,
                current_share,
                exact_share_equal,
                rounded_display_equal,
                share_changed,
                ..
            } => {
                assert_eq!(base_share.display, "10%");
                assert_eq!(current_share.display, "10%");
                assert_eq!(rounded_display_equal, Some(true));
                assert_eq!(exact_share_equal, Some(false));
                assert_eq!(share_changed, Some(true));
            }
            LogisticsComparisonResult::Incomparable { .. } => panic!("expected comparable"),
        }
    }

    #[test]
    fn rejects_foreign_org_empty_basis_out_of_period_duplicate_rows_and_period_mismatch() {
        let org_a = OrgId::from_parts(1, 0, 1);
        let org_b = OrgId::from_parts(1, 0, 2);
        assert_eq!(
            evaluate_logistics_variance(&org_b, e14_req(&org_a))
                .expect_err("org mismatch")
                .status,
            403
        );

        let mut no_basis = e14_req(&org_a);
        no_basis.basis_ref = "  ".into();
        let no_basis_resp = evaluate_logistics_variance(&org_a, no_basis).expect("handled");
        assert!(matches!(
            no_basis_resp.comparison,
            LogisticsComparisonResult::Incomparable {
                reason_code: "invalid_basis",
                ..
            }
        ));

        let mut out_of_period = e14_req(&org_a);
        out_of_period.base_period.rows[0].day = d(2026, 12, 15);
        out_of_period.base_period.rows.push(LogisticsSourceRow {
            id: "doc_101".into(),
            counterparty: "Дубликат".into(),
            day: d(2026, 12, 10),
            amount: rub(0),
        });
        let bad_rows = evaluate_logistics_variance(&org_a, out_of_period).expect("handled");
        match bad_rows.comparison {
            LogisticsComparisonResult::Comparable {
                base_reconciliation,
                ..
            } => {
                assert!(!base_reconciliation.matches);
                assert_eq!(base_reconciliation.out_of_period_row_ids, vec!["doc_101"]);
                assert_eq!(base_reconciliation.duplicate_row_ids, vec!["doc_101"]);
            }
            LogisticsComparisonResult::Incomparable { .. } => panic!("expected comparable"),
        }

        let mut mismatch_filter = e14_req(&org_a);
        mismatch_filter.expected_period = Some(LogisticsPeriodFilter {
            base_start: d(2026, 12, 1),
            base_end: d(2026, 12, 7),
            current_start: d(2026, 12, 14),
            current_end: d(2026, 12, 20),
        });
        let mismatch_resp = evaluate_logistics_variance(&org_a, mismatch_filter).expect("handled");
        assert!(matches!(
            mismatch_resp.comparison,
            LogisticsComparisonResult::Incomparable {
                reason_code: "period_mismatch",
                ..
            }
        ));
    }
}
