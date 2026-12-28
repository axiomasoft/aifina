//! Typed CQRS command and query dispatch for `MonthCloseDAG` (`Stage 0..11`).

#[path = "month_close/policy_storage.rs"]
pub mod policy_storage;

use aifina_core::{PrefixedUlid, ProblemDetails, canonicalize_jcs_string};
use serde::Deserialize;

use crate::application::month_close_dag::MonthCloseDagOrchestrator;
use crate::domain::coa::BookScope;
use crate::domain::month_close::finding_lookup::{
    PreflightSnapshotWithOrigin, attach_origin_snapshot,
};
use crate::domain::month_close::month_close_err;
use crate::domain::month_close::precheck::PrecheckReport;
use crate::domain::month_close::readiness::{
    AggregatedMonthCloseReadiness, ReadinessAggregationInput, aggregate_month_close_readiness,
};
use crate::ports::month_close::{
    ConfigureMonthClosePolicyCommand, MonthCloseRepository, RunMonthCloseCommand,
    SetMonthCloseInputsCommand,
};

/// Capability required by month-close write commands.
#[must_use]
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        "ledger.month_close.policy.configure"
        | "ledger.month_close.inputs.set"
        | "ledger.month_close.run" => Some("ledger.period.soft_close"),
        _ => None,
    }
}

/// Capability required by month-close read views.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    match key {
        "analytics.month_close_findings" => Some("ledger.entry.read"),
        "fin.month_close_preflight" => Some("ledger.month_close.run"),
        "fin.month_close_run"
        | "fin.vat_170_proportion"
        | "fin.deferred_tax_balance"
        | "fin.deferred_tax_items" => Some("ledger.entry.read"),
        _ => None,
    }
}

/// Typed read selectors for month-close runs, preflight, VAT 170, and PBU 18 snapshots.
#[derive(Debug, Clone)]
pub enum MonthCloseQuery {
    /// Read-only MC-01..MC-36 preflight report.
    Preflight {
        /// Book scope.
        book_code: BookScope,
        /// Posting period (`YYYY-MM`).
        posting_period: String,
    },
    /// Copilot findings from the period schedules and active signed rules.
    Copilot {
        /// Book scope.
        book_code: BookScope,
        /// Posting month.
        posting_period: String,
    },
    /// Active and historical `fin_month_close_run` rows.
    Runs {
        /// Book scope.
        book_code: BookScope,
        /// Posting period (`YYYY-MM`).
        posting_period: String,
    },
    /// Quarterly `tax_vat_170_proportion_snap` rows.
    Vat170 {
        /// Optional run ID filter.
        close_run_id: Option<PrefixedUlid>,
        /// Optional VAT period filter (`YYYY-Qn`).
        vat_period: Option<String>,
    },
    /// Category summary `tax_deferred_balance_snap` rows.
    DeferredBalances {
        /// Close run ID.
        close_run_id: PrefixedUlid,
    },
    /// Per-object `tax_deferred_item_snap` rows.
    DeferredItems {
        /// Close run ID.
        close_run_id: PrefixedUlid,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PeriodFilter {
    book_code: BookScope,
    posting_period: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Vat170Filter {
    #[serde(default)]
    close_run_id: Option<PrefixedUlid>,
    #[serde(default)]
    vat_period: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunFilter {
    close_run_id: PrefixedUlid,
}

fn parse_json<T: for<'de> Deserialize<'de>>(raw: &str, k: &str) -> Result<T, ProblemDetails> {
    serde_json::from_str(raw).map_err(|e| {
        month_close_err(
            "aifina.validation.invalid_payload",
            format!("{k}: {e}"),
            422,
        )
    })
}

/// Parses a registered month-close read query selector.
pub fn parse_query(key: &str, raw: &str) -> Result<Option<MonthCloseQuery>, ProblemDetails> {
    Ok(Some(match key {
        "fin.month_close_preflight" => {
            let f: PeriodFilter = parse_json(raw, key)?;
            MonthCloseQuery::Preflight {
                book_code: f.book_code,
                posting_period: f.posting_period,
            }
        }
        "analytics.month_close_findings" => {
            let f: PeriodFilter = parse_json(raw, key)?;
            MonthCloseQuery::Copilot {
                book_code: f.book_code,
                posting_period: f.posting_period,
            }
        }
        "fin.month_close_run" => {
            let f: PeriodFilter = parse_json(raw, key)?;
            MonthCloseQuery::Runs {
                book_code: f.book_code,
                posting_period: f.posting_period,
            }
        }
        "fin.vat_170_proportion" => {
            let f: Vat170Filter = parse_json(raw, key)?;
            MonthCloseQuery::Vat170 {
                close_run_id: f.close_run_id,
                vat_period: f.vat_period,
            }
        }
        "fin.deferred_tax_balance" => MonthCloseQuery::DeferredBalances {
            close_run_id: parse_json::<RunFilter>(raw, key)?.close_run_id,
        },
        "fin.deferred_tax_items" => MonthCloseQuery::DeferredItems {
            close_run_id: parse_json::<RunFilter>(raw, key)?.close_run_id,
        },
        _ => return Ok(None),
    }))
}

/// Attaches immutable v2 origin references and preserves the exact legacy v1 JCS snapshot.
pub fn attach_preflight_origin(
    report: PrecheckReport,
    org_id: &str,
    book_code: BookScope,
    include_copilot_translation: bool,
) -> Result<PreflightSnapshotWithOrigin, ProblemDetails> {
    attach_origin_snapshot(
        report,
        org_id,
        book_code.as_str(),
        include_copilot_translation,
    )
}

/// Evaluates read-only multi-source month-close readiness (`J05b`) without launching the DAG.
pub fn evaluate_preflight_readiness(
    input: ReadinessAggregationInput<'_>,
) -> Result<AggregatedMonthCloseReadiness, ProblemDetails> {
    aggregate_month_close_readiness(input)
}

/// Dispatches a registered month-close write command inside the caller's open transaction.
pub async fn dispatch<R: MonthCloseRepository>(
    repo: &mut R,
    key: &str,
    raw: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    let mut svc = MonthCloseDagOrchestrator::new(repo);
    let out = match key {
        "ledger.month_close.policy.configure" => {
            let id = svc
                .configure_policy(
                    parse_json::<ConfigureMonthClosePolicyCommand>(raw, key)?,
                    now_ms,
                )
                .await?;
            canonicalize_jcs_string(&serde_json::json!({ "policyId": id }))
        }
        "ledger.month_close.inputs.set" => {
            let id = svc
                .set_inputs(parse_json::<SetMonthCloseInputsCommand>(raw, key)?, now_ms)
                .await?;
            canonicalize_jcs_string(&serde_json::json!({ "inputsId": id }))
        }
        "ledger.month_close.run" => {
            let rec = svc
                .execute(parse_json::<RunMonthCloseCommand>(raw, key)?, now_ms)
                .await?;
            canonicalize_jcs_string(&rec)
        }
        _ => return Ok(None),
    };
    out.map(Some)
        .map_err(|e| month_close_err("aifina.ledger.serialize_failed", e.to_string(), 500))
}
