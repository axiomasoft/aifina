//! Forecast input completeness evaluation independent of balance amount and sign.
use super::super::helpers::{Row, field, invalid, scope};
use super::{ForecastTaxRules, authorized, inputs};
use crate::forecast::CashGapForecastQuery;
use aifina_core::{BusinessDate, CurrencyCode, ProblemDetails, TenantCtx};
use aifina_ports::DualDbSqlTx;
use serde::Serialize;

/// Category of an input source evaluated for forecast completeness.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// Organization-wide bank account coverage check.
    BankCoverage,
    /// Individual bank account balance in the reporting currency.
    BankAccount,
    /// Bank connection sync/auth freshness check.
    BankConnection,
    /// Bank account in a currency other than the reporting currency.
    CurrencyAccount,
    /// Payment request excluded due to hold or pending approval.
    PaymentRequest,
    /// Open invoice missing dated collection terms.
    InvoiceTerms,
    /// Outflow or obligation lacking a confirmed payment date.
    UndatedOutflow,
    /// Optional profile-controlled external integration (for example POS shifts).
    OptionalIntegration,
}

/// Coverage level reported separately from amount and sign.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CoverageState {
    /// Source is fully present and reconciled for `as_of_day`.
    Covered,
    /// Source exists with incomplete terms, pending sync, or excluded items.
    Partial,
    /// Required source data is absent or cannot confirm `as_of_day`.
    Missing,
    /// Account exists outside reporting currency or GL mapping coverage.
    OutsideCoverage,
    /// Optional integration is not enabled for this organization profile.
    NotConfigured,
}

/// Specific completeness/freshness status of one forecast input source.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SourceState {
    /// Reconciled non-zero balance or healthy connection.
    Confirmed,
    /// Explicitly reconciled balance equal to zero minor units.
    ConfirmedZero,
    /// Statement sync job is currently queued or dispatching.
    Loading,
    /// Bank connection is expired or awaiting token refresh.
    Disconnected,
    /// Daily balance exists with an unreconciled discrepancy (`GAP_DETECTED`).
    Unreconciled,
    /// Latest reconciled balance predates `as_of_day`.
    Stale,
    /// Latest imported statement period ends before `as_of_day`.
    IncompletePeriod,
    /// Account exists with no imported statement for `as_of_day`.
    MissingStatement,
    /// Organization has no bank accounts in the reporting currency.
    NoAccounts,
    /// Reconciled balance or open invoice lacks dated register terms.
    MissingTerms,
    /// Obligation or planned payment has no confirmed due date.
    MissingDueDate,
    /// Source is excluded because it has no GL mapping or uses another currency.
    OutsideCoverage,
    /// Payment request is quarantined under BEC hold.
    HoldExcluded,
    /// Payment request is escalated awaiting approval.
    AwaitingApproval,
    /// Optional integration is configured but missing expected period data.
    MissingPeriodData,
    /// Optional integration is absent by organization profile (not a failure).
    NotConfigured,
}

/// One source completeness observation without numeric balance or sign.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCompletenessEntry {
    /// Kind of source.
    pub kind: SourceKind,
    /// Identifier of the source record (account, connection, org, document, or integration).
    pub source_id: String,
    /// Coverage classification.
    pub coverage: CoverageState,
    /// Specific completeness/freshness state.
    pub state: SourceState,
    /// Source value date or latest known date when available (never fabricated).
    pub source_date: Option<BusinessDate>,
    /// Latest imported statement period end date when known.
    pub import_end_date: Option<BusinessDate>,
    /// Machine-readable reason code (distinct from balance sign/amount).
    pub reason_code: &'static str,
    /// Optional non-reporting currency code for excluded currency accounts.
    pub excluded_currency: Option<String>,
    /// Recommended follow-up action respecting the caller's import permission.
    pub action_hint: &'static str,
}

/// Profile-driven check for an optional external integration (such as POS shift feeds).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OptionalIntegrationCheck {
    /// Generic integration identifier (no vendor or product names).
    pub integration_id: String,
    /// True when the organization profile enables this integration.
    pub configured: bool,
    /// Most recent received business date when configured.
    pub last_received_date: Option<BusinessDate>,
    /// True when configured and expected data for `as_of_day` has not arrived.
    pub missing_period_data: bool,
}

/// Complete, access-checked input-completeness summary separate from numeric projections.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletenessReport {
    /// Target valuation date.
    pub as_of_day: BusinessDate,
    /// Reporting currency requested.
    pub currency: CurrencyCode,
    /// True only when all required inputs are confirmed without gaps.
    pub complete: bool,
    /// False whenever completeness is unknown or partial (suppresses confident conclusions).
    pub confident_conclusion_allowed: bool,
    /// False whenever bank balance cannot be confirmed as a numeric value.
    pub numeric_balance_allowed: bool,
    /// True only when at least one account has a reconciled zero balance and none are missing.
    pub confirmed_zero_cash: bool,
    /// Primary remediation action (never suggests role switching).
    pub recommended_action: &'static str,
    /// Required/core source observations.
    pub sources: Vec<SourceCompletenessEntry>,
    /// Profile-optional integration observations (unconfigured entries are non-blocking).
    pub optional_integrations: Vec<SourceCompletenessEntry>,
}

fn action_for_state(state: SourceState, can_import: bool) -> &'static str {
    match state {
        SourceState::Confirmed | SourceState::ConfirmedZero | SourceState::NotConfigured => "none",
        SourceState::Loading => {
            if can_import {
                "wait_for_sync"
            } else {
                "contact_administrator"
            }
        }
        SourceState::Disconnected => {
            if can_import {
                "reconnect_bank"
            } else {
                "contact_administrator"
            }
        }
        SourceState::MissingStatement
        | SourceState::NoAccounts
        | SourceState::Stale
        | SourceState::IncompletePeriod => {
            if can_import {
                "import_statement"
            } else {
                "contact_administrator"
            }
        }
        SourceState::Unreconciled => "reconcile_statement",
        SourceState::MissingTerms | SourceState::MissingDueDate => "assign_due_date",
        SourceState::OutsideCoverage => "configure_gl_mapping",
        SourceState::HoldExcluded | SourceState::AwaitingApproval => "review_request",
        SourceState::MissingPeriodData => "check_source",
    }
}

fn reason_for_state(state: SourceState) -> &'static str {
    match state {
        SourceState::Confirmed => "confirmed",
        SourceState::ConfirmedZero => "confirmed_zero_statement",
        SourceState::Loading => "sync_in_progress",
        SourceState::Disconnected => "bank_disconnected",
        SourceState::Unreconciled => "balance_unreconciled",
        SourceState::Stale => "balance_stale",
        SourceState::IncompletePeriod => "statement_period_incomplete",
        SourceState::MissingStatement => "statement_missing",
        SourceState::NoAccounts => "no_bank_accounts",
        SourceState::MissingTerms => "dated_terms_missing",
        SourceState::MissingDueDate => "due_date_missing",
        SourceState::OutsideCoverage => "outside_coverage",
        SourceState::HoldExcluded => "payment_request_on_hold",
        SourceState::AwaitingApproval => "payment_request_awaiting_approval",
        SourceState::MissingPeriodData => "integration_period_missing",
        SourceState::NotConfigured => "integration_not_configured",
    }
}

fn parse_kind(raw: &str) -> Result<SourceKind, ProblemDetails> {
    match raw {
        "bank_coverage" => Ok(SourceKind::BankCoverage),
        "bank_account" => Ok(SourceKind::BankAccount),
        "bank_connection" => Ok(SourceKind::BankConnection),
        "currency_account" => Ok(SourceKind::CurrencyAccount),
        "payment_request" => Ok(SourceKind::PaymentRequest),
        "invoice_terms" => Ok(SourceKind::InvoiceTerms),
        other => Err(invalid(format!("Unknown source_status kind: {other}"))),
    }
}

fn parse_coverage(raw: &str) -> Result<CoverageState, ProblemDetails> {
    match raw {
        "COVERED" => Ok(CoverageState::Covered),
        "PARTIAL" => Ok(CoverageState::Partial),
        "MISSING" => Ok(CoverageState::Missing),
        "OUTSIDE_COVERAGE" => Ok(CoverageState::OutsideCoverage),
        "NOT_CONFIGURED" => Ok(CoverageState::NotConfigured),
        other => Err(invalid(format!("Unknown coverage state: {other}"))),
    }
}

fn parse_state(raw: &str) -> Result<SourceState, ProblemDetails> {
    match raw {
        "CONFIRMED" => Ok(SourceState::Confirmed),
        "CONFIRMED_ZERO" => Ok(SourceState::ConfirmedZero),
        "LOADING" => Ok(SourceState::Loading),
        "DISCONNECTED" => Ok(SourceState::Disconnected),
        "UNRECONCILED" => Ok(SourceState::Unreconciled),
        "STALE" => Ok(SourceState::Stale),
        "INCOMPLETE_PERIOD" => Ok(SourceState::IncompletePeriod),
        "MISSING_STATEMENT" => Ok(SourceState::MissingStatement),
        "NO_ACCOUNTS" => Ok(SourceState::NoAccounts),
        "MISSING_TERMS" => Ok(SourceState::MissingTerms),
        "MISSING_DUE_DATE" => Ok(SourceState::MissingDueDate),
        "OUTSIDE_COVERAGE" => Ok(SourceState::OutsideCoverage),
        "HOLD_EXCLUDED" => Ok(SourceState::HoldExcluded),
        "AWAITING_APPROVAL" => Ok(SourceState::AwaitingApproval),
        "MISSING_PERIOD_DATA" => Ok(SourceState::MissingPeriodData),
        "NOT_CONFIGURED" => Ok(SourceState::NotConfigured),
        other => Err(invalid(format!("Unknown source state: {other}"))),
    }
}

fn parse_opt_date(row: &Row, key: &str) -> Result<Option<BusinessDate>, ProblemDetails> {
    match row.get(key).map(String::as_str) {
        None | Some("") => Ok(None),
        Some(raw) => BusinessDate::parse(raw).map(Some).map_err(invalid),
    }
}

/// Parse one `source_status` row emitted by `inputs.sql` into a typed completeness entry.
pub(crate) fn parse_source_status_row(
    row: &Row,
) -> Result<SourceCompletenessEntry, ProblemDetails> {
    let kind = parse_kind(field(row, "held")?)?;
    let source_id = field(row, "id")?.to_owned();
    let coverage = parse_coverage(field(row, "igk_contract_id")?)?;
    let state = parse_state(field(row, "status")?)?;
    let (source_date, excluded_currency) = if kind == SourceKind::CurrencyAccount {
        (None, row.get("tag").cloned())
    } else {
        (parse_opt_date(row, "tag")?, None)
    };
    let import_end_date = parse_opt_date(row, "maturity")?;
    Ok(SourceCompletenessEntry {
        kind,
        source_id,
        coverage,
        state,
        source_date,
        import_end_date,
        reason_code: reason_for_state(state),
        excluded_currency,
        action_hint: action_for_state(state, true),
    })
}

fn state_priority(state: SourceState) -> u8 {
    match state {
        SourceState::Loading => 0,
        SourceState::Disconnected => 1,
        SourceState::Unreconciled => 2,
        SourceState::Stale => 3,
        SourceState::IncompletePeriod => 4,
        SourceState::OutsideCoverage => 5,
        SourceState::MissingTerms => 6,
        SourceState::MissingStatement => 7,
        SourceState::NoAccounts => 8,
        SourceState::MissingDueDate => 9,
        SourceState::MissingPeriodData => 10,
        SourceState::HoldExcluded => 11,
        SourceState::AwaitingApproval => 12,
        SourceState::Confirmed | SourceState::ConfirmedZero | SourceState::NotConfigured => 99,
    }
}

pub(crate) fn is_blocking_account_state(state: SourceState) -> bool {
    !matches!(state, SourceState::Confirmed | SourceState::ConfirmedZero)
}

/// Fail-closed error when no bank accounts (or no confirmed bank account rows) exist.
pub(crate) fn no_accounts_error(report: &CompletenessReport) -> ProblemDetails {
    let mut reasons: Vec<&'static str> = report
        .sources
        .iter()
        .filter(|e| !matches!(e.state, SourceState::Confirmed | SourceState::ConfirmedZero))
        .map(|e| e.reason_code)
        .collect();
    reasons.dedup();
    let suffix = if reasons.is_empty() {
        "no_bank_accounts".to_owned()
    } else {
        reasons.join(", ")
    };
    ProblemDetails::from_code(
        "aifina.treasury.source_no_accounts",
        format!(
            "No confirmed bank accounts or statements for asOfDay; numeric opening balance is unavailable (reasons: {suffix}; action: {})",
            report.recommended_action
        ),
    )
    .with_status(409)
}

/// Translate unconfirmed bank account statuses into a structured `ProblemDetails`,
/// preserving every simultaneously applicable reason code.
pub(crate) fn account_error(entries: &[SourceCompletenessEntry]) -> ProblemDetails {
    let primary = entries
        .iter()
        .filter(|e| is_blocking_account_state(e.state))
        .min_by_key(|e| state_priority(e.state));
    let Some(entry) = primary else {
        return ProblemDetails::from_code(
            "aifina.treasury.source_unavailable",
            "Missing reconciled closing bank balance for asOfDay; check the bank statement source",
        )
        .with_status(409);
    };
    let mut reasons: Vec<&'static str> = entries
        .iter()
        .filter(|e| is_blocking_account_state(e.state))
        .map(|e| e.reason_code)
        .collect();
    reasons.sort_unstable();
    reasons.dedup();
    let reasons_list = reasons.join(", ");
    let (code, status, detail) = match entry.state {
        SourceState::Loading => (
            "aifina.treasury.source_loading",
            503,
            "Bank statement sync is still in progress for asOfDay; retry after completion",
        ),
        SourceState::Disconnected => (
            "aifina.treasury.source_disconnected",
            503,
            "Bank connection is disconnected or expired; reconnect and re-verify source",
        ),
        SourceState::Unreconciled => (
            "aifina.treasury.source_unreconciled",
            409,
            "Bank closing balance has an unreconciled discrepancy for asOfDay",
        ),
        SourceState::Stale => (
            "aifina.treasury.source_stale",
            409,
            "Latest reconciled bank balance predates asOfDay; refresh statement coverage",
        ),
        SourceState::IncompletePeriod => (
            "aifina.treasury.source_incomplete_period",
            409,
            "Imported bank statement period ends before asOfDay",
        ),
        SourceState::OutsideCoverage => (
            "aifina.treasury.source_outside_coverage",
            422,
            "Bank account is outside ledger coverage; configure a mapped cash account",
        ),
        SourceState::MissingTerms => (
            "aifina.treasury.source_unavailable",
            409,
            "Missing dated treasury terms for reconciled bank account",
        ),
        _ => (
            "aifina.treasury.source_unavailable",
            409,
            "Missing reconciled closing bank balance for asOfDay; check the bank statement source",
        ),
    };
    ProblemDetails::from_code(
        code,
        format!(
            "{detail} (reasons: {reasons_list}; action: {})",
            entry.action_hint
        ),
    )
    .with_status(status)
}

/// Evaluate forecast input completeness purely from `source_status` rows and optional context.
pub fn evaluate_completeness(
    as_of_day: BusinessDate,
    currency: CurrencyCode,
    can_import: bool,
    status_rows: &[Row],
    undated_outflow_ids: &[String],
    optional_checks: &[OptionalIntegrationCheck],
) -> Result<CompletenessReport, ProblemDetails> {
    let mut sources = Vec::with_capacity(status_rows.len() + undated_outflow_ids.len());
    for row in status_rows {
        let mut entry = parse_source_status_row(row)?;
        entry.action_hint = action_for_state(entry.state, can_import);
        sources.push(entry);
    }
    for outflow_id in undated_outflow_ids {
        sources.push(SourceCompletenessEntry {
            kind: SourceKind::UndatedOutflow,
            source_id: outflow_id.clone(),
            coverage: CoverageState::Missing,
            state: SourceState::MissingDueDate,
            source_date: None,
            import_end_date: None,
            reason_code: reason_for_state(SourceState::MissingDueDate),
            excluded_currency: None,
            action_hint: action_for_state(SourceState::MissingDueDate, can_import),
        });
    }

    let mut optional_integrations = Vec::with_capacity(optional_checks.len());
    for check in optional_checks {
        let (coverage, state) = if !check.configured {
            (CoverageState::NotConfigured, SourceState::NotConfigured)
        } else if check.missing_period_data {
            (CoverageState::Missing, SourceState::MissingPeriodData)
        } else {
            (CoverageState::Covered, SourceState::Confirmed)
        };
        optional_integrations.push(SourceCompletenessEntry {
            kind: SourceKind::OptionalIntegration,
            source_id: check.integration_id.clone(),
            coverage,
            state,
            source_date: if check.configured {
                check.last_received_date
            } else {
                None
            },
            import_end_date: None,
            reason_code: reason_for_state(state),
            excluded_currency: None,
            action_hint: action_for_state(state, can_import),
        });
    }

    let account_entries: Vec<&SourceCompletenessEntry> = sources
        .iter()
        .filter(|e| e.kind == SourceKind::BankAccount)
        .collect();
    let has_no_accounts = sources.iter().any(|e| e.state == SourceState::NoAccounts);
    let any_account_unconfirmed = account_entries
        .iter()
        .any(|e| !matches!(e.state, SourceState::Confirmed | SourceState::ConfirmedZero));
    let numeric_balance_allowed =
        !has_no_accounts && !account_entries.is_empty() && !any_account_unconfirmed;
    let confirmed_zero_cash = numeric_balance_allowed
        && account_entries
            .iter()
            .all(|e| e.state == SourceState::ConfirmedZero);

    let any_core_blocker = sources
        .iter()
        .any(|e| !matches!(e.state, SourceState::Confirmed | SourceState::ConfirmedZero));
    let any_optional_blocker = optional_integrations
        .iter()
        .any(|e| e.state == SourceState::MissingPeriodData);
    // An empty or unconfirmed bank set can never yield `complete = true`.
    let complete = numeric_balance_allowed && !any_core_blocker && !any_optional_blocker;
    let confident_conclusion_allowed = complete;

    let recommended_action = if complete {
        "none"
    } else if let Some(entry) = sources
        .iter()
        .chain(optional_integrations.iter())
        .filter(|e| {
            !matches!(
                e.state,
                SourceState::Confirmed | SourceState::ConfirmedZero | SourceState::NotConfigured
            )
        })
        .min_by_key(|e| state_priority(e.state))
    {
        entry.action_hint
    } else if can_import {
        "import_statement"
    } else {
        "contact_administrator"
    };

    Ok(CompletenessReport {
        as_of_day,
        currency,
        complete,
        confident_conclusion_allowed,
        numeric_balance_allowed,
        confirmed_zero_cash,
        recommended_action,
        sources,
        optional_integrations,
    })
}

/// Load and evaluate forecast input completeness inside an authorized read transaction.
///
/// Never exposes source names, counts, or amounts when `ctx` lacks full org scope or `read_sensitive`.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit inputs keep authorization, import permission, undated outflows and profile integrations separate"
)]
pub async fn load_completeness(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    can_import: bool,
    undated_outflow_ids: &[String],
    optional_checks: &[OptionalIntegrationCheck],
) -> Result<CompletenessReport, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    let facts = inputs::fetch_fact_rows(db, ctx, q, bank_ledger_account, rules).await?;
    let status_rows: Vec<Row> = facts
        .into_iter()
        .filter(|r| r.get("kind").map(String::as_str) == Some("source_status"))
        .collect();
    evaluate_completeness(
        q.as_of_day,
        q.currency,
        can_import,
        &status_rows,
        undated_outflow_ids,
        optional_checks,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forecast::{query::WorkCalendar, tax_piggy_bank::ScheduledOutflow};
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, Money, OrgId, SessionId, TenantId};
    use aifina_ports::{SqlCell, SqlParam, SqlRow};
    use std::collections::BTreeMap;

    struct DummyRules;

    impl ForecastTaxRules for DummyRules {
        fn jurisdiction(&self) -> &'static str {
            "RU"
        }
        fn is_working(&self, day_kind: &str) -> Result<bool, ProblemDetails> {
            Ok(day_kind == "WORKING")
        }
        fn outstanding_tax(
            &self,
            obligation: Money,
            reserved_minor: i64,
        ) -> Result<Money, ProblemDetails> {
            Money::new(
                (obligation.minor - reserved_minor).max(0),
                obligation.currency,
            )
            .map_err(invalid)
        }
        fn verify_due(
            &self,
            _calendar: &WorkCalendar,
            _first: BusinessDate,
            _end: BusinessDate,
            _row: &ScheduledOutflow,
        ) -> Result<(), ProblemDetails> {
            Ok(())
        }
    }

    struct StubTx {
        rows: Vec<SqlRow>,
        queried: usize,
    }

    impl DualDbSqlTx for StubTx {
        async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
            Ok(())
        }
        async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
            Ok(())
        }
        async fn execute(
            &mut self,
            _sql: &str,
            _params: Vec<SqlParam>,
        ) -> Result<u64, ProblemDetails> {
            Err(invalid("read-only test"))
        }
        async fn query_rows(
            &mut self,
            _sql: &str,
            _params: Vec<SqlParam>,
        ) -> Result<Vec<SqlRow>, ProblemDetails> {
            self.queried += 1;
            Ok(self.rows.clone())
        }
    }

    fn ctx(visible: &str, read_sensitive: bool) -> TenantCtx {
        TenantCtx {
            org_id: OrgId::from_parts(1, 0, 1),
            actor_id: ActorId::from_parts(1, 0, 2),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::from_parts(1, 0, 3),
            session_id: SessionId::from_parts(1, 0, 4),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: visible.to_owned(),
            read_sensitive,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn query(day: BusinessDate) -> CashGapForecastQuery {
        CashGapForecastQuery {
            as_of_day: day,
            horizon_days: 30,
            currency: CurrencyCode::RUB,
        }
    }

    fn status_row(
        id: &str,
        date: Option<&str>,
        held: &str,
        coverage: &str,
        import_end: Option<&str>,
        status: &str,
    ) -> SqlRow {
        let mut map = BTreeMap::new();
        map.insert("kind".to_owned(), SqlCell::Text("source_status".to_owned()));
        map.insert("id".to_owned(), SqlCell::Text(id.to_owned()));
        if let Some(d) = date {
            map.insert("tag".to_owned(), SqlCell::Text(d.to_owned()));
        }
        map.insert("held".to_owned(), SqlCell::Text(held.to_owned()));
        map.insert(
            "igk_contract_id".to_owned(),
            SqlCell::Text(coverage.to_owned()),
        );
        if let Some(imp) = import_end {
            map.insert("maturity".to_owned(), SqlCell::Text(imp.to_owned()));
        }
        map.insert("status".to_owned(), SqlCell::Text(status.to_owned()));
        SqlRow(map)
    }

    fn jurisdiction_row() -> SqlRow {
        let mut map = BTreeMap::new();
        map.insert("kind".to_owned(), SqlCell::Text("jurisdiction".to_owned()));
        map.insert("status".to_owned(), SqlCell::Text("RU".to_owned()));
        SqlRow(map)
    }

    #[tokio::test]
    async fn e4_distinguishes_new_firm_loading_disconnect_confirmed_zero_and_no_import_right() {
        let day = BusinessDate::new(2026, 12, 21).expect("valid date");
        let q = query(day);
        let owner = ctx("*", true);

        // 1. New firm: no accounts -> no numeric balance, no zero cash.
        let mut db = StubTx {
            rows: vec![
                jurisdiction_row(),
                status_row(
                    "org_1",
                    None,
                    "bank_coverage",
                    "MISSING",
                    None,
                    "NO_ACCOUNTS",
                ),
            ],
            queried: 0,
        };
        let report = load_completeness(&mut db, &owner, &q, "acc_51", &DummyRules, true, &[], &[])
            .await
            .expect("completeness report");
        assert!(!report.complete);
        assert!(!report.confident_conclusion_allowed);
        assert!(!report.numeric_balance_allowed);
        assert!(!report.confirmed_zero_cash);
        assert_eq!(report.recommended_action, "import_statement");
        assert_eq!(report.sources[0].state, SourceState::NoAccounts);

        // 2. Loading delay -> distinct from failure and incomplete period.
        let mut db_load = StubTx {
            rows: vec![
                jurisdiction_row(),
                status_row("bnk_1", None, "bank_account", "MISSING", None, "LOADING"),
            ],
            queried: 0,
        };
        let loading = load_completeness(
            &mut db_load,
            &owner,
            &q,
            "acc_51",
            &DummyRules,
            true,
            &[],
            &[],
        )
        .await
        .expect("loading report");
        assert!(!loading.numeric_balance_allowed);
        assert!(!loading.confirmed_zero_cash);
        assert_eq!(loading.sources[0].state, SourceState::Loading);
        assert_eq!(loading.recommended_action, "wait_for_sync");

        // 3. Disconnected bank -> distinct from loading.
        let mut db_disc = StubTx {
            rows: vec![
                jurisdiction_row(),
                status_row(
                    "bnk_1",
                    Some("2026-12-18"),
                    "bank_account",
                    "MISSING",
                    Some("2026-12-18"),
                    "DISCONNECTED",
                ),
            ],
            queried: 0,
        };
        let disc = load_completeness(
            &mut db_disc,
            &owner,
            &q,
            "acc_51",
            &DummyRules,
            true,
            &[],
            &[],
        )
        .await
        .expect("disconnected report");
        assert!(!disc.numeric_balance_allowed);
        assert_eq!(disc.sources[0].state, SourceState::Disconnected);
        assert_eq!(
            disc.sources[0].source_date,
            BusinessDate::new(2026, 12, 18).ok()
        );
        assert_eq!(disc.recommended_action, "reconnect_bank");

        // 4. Restricted owner without import permission: gets contact action, no fake loading, no role switch.
        let no_import = load_completeness(
            &mut db_disc,
            &owner,
            &q,
            "acc_51",
            &DummyRules,
            false,
            &[],
            &[],
        )
        .await
        .expect("no-import report");
        assert!(!no_import.numeric_balance_allowed);
        assert_eq!(no_import.sources[0].state, SourceState::Disconnected);
        assert_eq!(no_import.recommended_action, "contact_administrator");
        assert_eq!(no_import.sources[0].action_hint, "contact_administrator");

        // 5. Confirmed zero statement -> ONLY this yields confirmed zero with date.
        let mut db_zero = StubTx {
            rows: vec![
                jurisdiction_row(),
                status_row(
                    "bnk_1",
                    Some("2026-12-21"),
                    "bank_account",
                    "COVERED",
                    Some("2026-12-21"),
                    "CONFIRMED_ZERO",
                ),
            ],
            queried: 0,
        };
        let zero = load_completeness(
            &mut db_zero,
            &owner,
            &q,
            "acc_51",
            &DummyRules,
            true,
            &[],
            &[],
        )
        .await
        .expect("confirmed zero report");
        assert!(zero.complete);
        assert!(zero.confident_conclusion_allowed);
        assert!(zero.numeric_balance_allowed);
        assert!(zero.confirmed_zero_cash);
        assert_eq!(zero.sources[0].source_date, Some(day));
        assert_eq!(zero.recommended_action, "none");

        // 6. Unauthorized scope -> 403 with zero DB queries.
        let restricted = ctx("dir_a", true);
        let mut db_unauth = StubTx {
            rows: vec![],
            queried: 0,
        };
        let err = load_completeness(
            &mut db_unauth,
            &restricted,
            &q,
            "acc_51",
            &DummyRules,
            false,
            &[],
            &[],
        )
        .await
        .expect_err("restricted scope rejected");
        assert_eq!(err.status, 403);
        assert_eq!(db_unauth.queried, 0);
    }

    #[tokio::test]
    async fn e5_reports_outside_coverage_undated_outflow_stale_period_and_optional_integrations() {
        let day = BusinessDate::new(2026, 12, 21).expect("valid date");
        let q = query(day);
        let owner = ctx("*", true);

        let mut db = StubTx {
            rows: vec![
                jurisdiction_row(),
                status_row(
                    "bnk_1",
                    Some("2026-12-21"),
                    "bank_account",
                    "COVERED",
                    Some("2026-12-21"),
                    "CONFIRMED",
                ),
                status_row(
                    "bnk_2",
                    None,
                    "bank_account",
                    "OUTSIDE_COVERAGE",
                    None,
                    "OUTSIDE_COVERAGE",
                ),
                status_row(
                    "bnk_3",
                    Some("2026-12-18"),
                    "bank_account",
                    "MISSING",
                    Some("2026-12-18"),
                    "STALE",
                ),
                status_row(
                    "bnk_4",
                    Some("2026-12-19"),
                    "bank_account",
                    "MISSING",
                    Some("2026-12-19"),
                    "INCOMPLETE_PERIOD",
                ),
            ],
            queried: 0,
        };

        // Configured POS shift integration missing a shift -> blocks confident conclusion.
        let report_missing_shift = load_completeness(
            &mut db,
            &owner,
            &q,
            "acc_51",
            &DummyRules,
            true,
            &["pay_undated_1".to_owned()],
            &[OptionalIntegrationCheck {
                integration_id: "pos_shifts".to_owned(),
                configured: true,
                last_received_date: BusinessDate::new(2026, 12, 20).ok(),
                missing_period_data: true,
            }],
        )
        .await
        .expect("report with missing shift");
        assert!(!report_missing_shift.complete);
        assert!(!report_missing_shift.confident_conclusion_allowed);
        assert!(!report_missing_shift.numeric_balance_allowed);
        assert!(
            report_missing_shift
                .sources
                .iter()
                .any(|s| { s.source_id == "bnk_2" && s.state == SourceState::OutsideCoverage })
        );
        assert!(
            report_missing_shift
                .sources
                .iter()
                .any(|s| { s.source_id == "bnk_3" && s.state == SourceState::Stale })
        );
        assert!(
            report_missing_shift
                .sources
                .iter()
                .any(|s| { s.source_id == "bnk_4" && s.state == SourceState::IncompletePeriod })
        );
        assert!(
            report_missing_shift.sources.iter().any(|s| {
                s.source_id == "pay_undated_1" && s.state == SourceState::MissingDueDate
            })
        );
        assert_eq!(
            report_missing_shift.optional_integrations[0].state,
            SourceState::MissingPeriodData
        );

        // Company without that optional integration -> NOT reported as a lost shift!
        let mut db_clean = StubTx {
            rows: vec![
                jurisdiction_row(),
                status_row(
                    "bnk_1",
                    Some("2026-12-21"),
                    "bank_account",
                    "COVERED",
                    Some("2026-12-21"),
                    "CONFIRMED",
                ),
            ],
            queried: 0,
        };
        let clean = load_completeness(
            &mut db_clean,
            &owner,
            &q,
            "acc_51",
            &DummyRules,
            true,
            &[],
            &[OptionalIntegrationCheck {
                integration_id: "pos_shifts".to_owned(),
                configured: false,
                last_received_date: None,
                missing_period_data: false,
            }],
        )
        .await
        .expect("report without optional integration");
        assert!(clean.complete);
        assert!(clean.confident_conclusion_allowed);
        assert!(clean.numeric_balance_allowed);
        assert_eq!(
            clean.optional_integrations[0].coverage,
            CoverageState::NotConfigured
        );
        assert_eq!(
            clean.optional_integrations[0].state,
            SourceState::NotConfigured
        );
    }

    #[tokio::test]
    async fn inputs_load_maps_unconfirmed_account_to_specific_problem_details() {
        let day = BusinessDate::new(2026, 12, 21).expect("valid date");
        let q = query(day);
        let owner = ctx("*", true);

        let cash_row = || {
            let mut map = BTreeMap::new();
            map.insert("kind".to_owned(), SqlCell::Text("cash".to_owned()));
            map.insert("id".to_owned(), SqlCell::Text("bnk_1".to_owned()));
            map.insert("held".to_owned(), SqlCell::Text("0".to_owned()));
            SqlRow(map)
        };

        for (status, expected_code, expected_http) in [
            ("LOADING", "aifina.treasury.source_loading", 503),
            ("DISCONNECTED", "aifina.treasury.source_disconnected", 503),
            ("UNRECONCILED", "aifina.treasury.source_unreconciled", 409),
            ("STALE", "aifina.treasury.source_stale", 409),
            (
                "INCOMPLETE_PERIOD",
                "aifina.treasury.source_incomplete_period",
                409,
            ),
            (
                "OUTSIDE_COVERAGE",
                "aifina.treasury.source_outside_coverage",
                422,
            ),
            (
                "MISSING_STATEMENT",
                "aifina.treasury.source_unavailable",
                409,
            ),
        ] {
            let mut db = StubTx {
                rows: vec![
                    jurisdiction_row(),
                    cash_row(),
                    status_row("bnk_1", None, "bank_account", "MISSING", None, status),
                ],
                queried: 0,
            };
            let err = inputs::load(&mut db, &owner, &q, "acc_51", &DummyRules)
                .await
                .err()
                .expect("unconfirmed account rejected");
            assert_eq!(err.code, expected_code, "status={status}");
            assert_eq!(err.status, expected_http, "status={status}");
        }

        // Empty status_rows must NEVER report complete=true or confident_conclusion_allowed=true.
        let empty = evaluate_completeness(day, CurrencyCode::RUB, false, &[], &[], &[])
            .expect("empty completeness");
        assert!(!empty.complete);
        assert!(!empty.confident_conclusion_allowed);
        assert!(!empty.numeric_balance_allowed);
        assert_eq!(empty.recommended_action, "contact_administrator");

        // NO_ACCOUNTS fails inputs::load closed with 409 and no numeric opening balance.
        let mut db_empty = StubTx {
            rows: vec![
                jurisdiction_row(),
                status_row(
                    "org_1",
                    None,
                    "bank_coverage",
                    "MISSING",
                    None,
                    "NO_ACCOUNTS",
                ),
            ],
            queried: 0,
        };
        let no_acct = inputs::load(&mut db_empty, &owner, &q, "acc_51", &DummyRules)
            .await
            .err()
            .expect("NO_ACCOUNTS rejected");
        assert_eq!(no_acct.status, 409);
        assert_eq!(no_acct.code, "aifina.treasury.source_no_accounts");

        // Simultaneous STALE + INCOMPLETE_PERIOD preserves BOTH reason codes in error detail.
        let mut db_dual = StubTx {
            rows: vec![
                jurisdiction_row(),
                cash_row(),
                status_row(
                    "bnk_1",
                    Some("2026-12-18"),
                    "bank_account",
                    "MISSING",
                    Some("2026-12-18"),
                    "STALE",
                ),
                status_row(
                    "bnk_1",
                    Some("2026-12-18"),
                    "bank_account",
                    "MISSING",
                    Some("2026-12-18"),
                    "INCOMPLETE_PERIOD",
                ),
            ],
            queried: 0,
        };
        let dual_err = inputs::load(&mut db_dual, &owner, &q, "acc_51", &DummyRules)
            .await
            .err()
            .expect("dual stale+incomplete rejected");
        assert_eq!(dual_err.status, 409);
        assert!(dual_err.detail.contains("balance_stale"));
        assert!(dual_err.detail.contains("statement_period_incomplete"));
    }
}
