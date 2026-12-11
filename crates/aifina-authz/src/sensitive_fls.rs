//! Two-legged sensitive FLS (`MandatorySecurityRewriter`) with `OverlaySandbox` parity and
//! re-exported `k >= 3` + `2*max <= total` payroll aggregation and `AuditReadObligation` (`Δ1`)
//! (`Access 02 §2.1–2.2`).

use std::collections::BTreeSet;

use aifina_core::{Money, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::ability_catalog::SensitivityLevel;
use crate::pdp::SubjectSnapshot;

pub use crate::payroll_aggregation::{
    AuditReadTx, MIN_K_ANONYMITY, PayrollAccrualInput, PayrollPostingBucket, ReadAuditEntry,
    StickyPayrollRouter, execute_fail_closed_audited_read, requires_audit_read,
};

/// Canonical semantic rejection code for protected drill-down (`Access 02 §2.1`).
pub const ERR_SENSITIVE_SCOPE_DENIED: &str = "ERR_SENSITIVE_SCOPE_DENIED";

/// Reporting obligations returned alongside every `SemanticQuery` / report result (`INV-SEM-2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportingObligations {
    /// `true` iff one or more sensitive journal entries or bank rows were withheld.
    pub masked_sensitive_rows: bool,
    /// `true` iff department payroll rows were rolled up to `direction_id = None`.
    pub anonymized_payroll_rollup: bool,
}

/// Semantic rejection emitted when drilling down directly into a withheld sensitive node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SensitiveScopeDeniedError {
    /// Stable rejection code (`"ERR_SENSITIVE_SCOPE_DENIED"`).
    pub code: String,
    /// Diagnostic explanation.
    pub message: String,
}

impl SensitiveScopeDeniedError {
    /// Converts into canonical RFC 9457 [`ProblemDetails`] (`HTTP 403`).
    #[must_use]
    pub fn to_problem_details(&self) -> ProblemDetails {
        ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            format!("{}: {}", self.code, self.message),
        )
    }
}

/// Journal line record fed through [`MandatorySecurityRewriter`].
/// Serializes monetary amounts strictly as L0 [`Money`] (`{"currency":"RUB","minor":"1250050"}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalLineRow {
    /// Parent journal entry ID (`entry_id`: both Dr & Cr legs share this ID).
    pub entry_id: String,
    /// Line ID.
    pub line_id: String,
    /// Account code (e.g. `"26"`, `"70"`, `"84"`, `"75"`).
    pub account_code: String,
    /// Optional direction/CFD (`dir_...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction_id: Option<String>,
    /// Debit amount in L0 [`Money`] wire format (`minor = 0` if credit leg).
    pub debit: Money,
    /// Credit amount in L0 [`Money`] wire format (`minor = 0` if debit leg).
    pub credit: Money,
    /// Whole-entry sensitivity marker (`ref_article.is_sensitive` / payroll `is_sensitive_entry`).
    pub is_sensitive_entry: bool,
    /// Executive secret flag (requires explicit `authz_resource_grant` in addition to `payroll.sensitive.read`).
    pub is_executive_secret: bool,
    /// Optional secret resource ID (`pay_...`) for `authz_resource_grant`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executive_resource_id: Option<String>,
}

/// Imported bank statement row (`imp_row`), inheriting sensitivity from matched payroll runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BankStatementRow {
    /// Row ID.
    pub row_id: String,
    /// Amount in L0 [`Money`] wire format.
    pub amount: Money,
    /// Payment purpose text (never leaks sensitive payroll payee when hidden).
    pub purpose: String,
    /// Matched payroll register ID, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_payroll_run_id: Option<String>,
    /// Explicit sensitivity flag.
    pub is_sensitive: bool,
    /// Whether matched to a sensitive payroll register (propagated before filtering).
    pub matched_sensitive_payroll: bool,
    /// Executive secret flag.
    pub is_executive_secret: bool,
    /// Optional executive resource ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executive_resource_id: Option<String>,
}

/// Execution context for [`MandatorySecurityRewriter`] (enforces parity across live, export, and
/// `OverlaySandbox`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuerySecurityMode {
    /// `true` inside `OverlaySandbox` / `What-If` (`is_sandbox = 1`).
    pub is_sandbox: bool,
    /// `true` for XLSX/PDF/CSV exports (`report.export.download`).
    pub is_export: bool,
}

/// Filtered ledger result guaranteeing `SUM(debit_minor) == SUM(credit_minor)` on visible lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewrittenJournalResult {
    /// Visible journal lines after dual-leg filtering.
    pub visible_lines: Vec<JournalLineRow>,
    /// Total visible debits (`i128`).
    pub total_debit_minor: i128,
    /// Total visible credits (`i128`).
    pub total_credit_minor: i128,
    /// Reporting obligations (`maskedSensitiveRows: true` if any entry was withheld).
    pub obligations: ReportingObligations,
}

/// Filtered bank rows with matched-payroll sensitivity propagation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewrittenBankResult {
    /// Visible bank rows.
    pub visible_rows: Vec<BankStatementRow>,
    /// Reporting obligations (`maskedSensitiveRows: true` if any row was withheld).
    pub obligations: ReportingObligations,
}

/// Two-legged security rewriter applied identically to live queries, exports, and `OverlaySandbox`.
pub struct MandatorySecurityRewriter;

impl MandatorySecurityRewriter {
    fn can_view_entry(
        snapshot: &SubjectSnapshot,
        is_sensitive: bool,
        is_executive_secret: bool,
        executive_resource_id: Option<&str>,
    ) -> bool {
        if !is_sensitive && !is_executive_secret {
            return true;
        }
        if !snapshot.read_sensitive || !snapshot.has_effective_ability("payroll.sensitive.read") {
            return false;
        }
        if is_executive_secret {
            return executive_resource_id
                .is_some_and(|rid| snapshot.executive_secret_grants.contains(rid));
        }
        true
    }

    /// Removes EVERY leg of any sensitive entry BEFORE aggregation (`GROUP BY`), preserving
    /// double-entry balance `SUM(Dr) == SUM(Cr)` without counterleg leakage.
    #[must_use]
    pub fn filter_journal_lines(
        snapshot: &SubjectSnapshot,
        _mode: QuerySecurityMode,
        lines: &[JournalLineRow],
    ) -> RewrittenJournalResult {
        let mut sensitive_entries: BTreeSet<&str> = BTreeSet::new();
        for line in lines {
            if !Self::can_view_entry(
                snapshot,
                line.is_sensitive_entry,
                line.is_executive_secret,
                line.executive_resource_id.as_deref(),
            ) {
                sensitive_entries.insert(line.entry_id.as_str());
            }
        }

        let mut visible_lines = Vec::new();
        let mut total_debit: i128 = 0;
        let mut total_credit: i128 = 0;
        let mut masked_any = false;

        for line in lines {
            if sensitive_entries.contains(line.entry_id.as_str()) {
                masked_any = true;
                continue;
            }
            total_debit += i128::from(line.debit.minor);
            total_credit += i128::from(line.credit.minor);
            visible_lines.push(line.clone());
        }

        RewrittenJournalResult {
            visible_lines,
            total_debit_minor: total_debit,
            total_credit_minor: total_credit,
            obligations: ReportingObligations {
                masked_sensitive_rows: masked_any,
                anonymized_payroll_rollup: false,
            },
        }
    }

    /// Propagates sensitivity to bank statement rows matched with sensitive payroll registers and
    /// hides withheld rows identically in live, export, and `OverlaySandbox` paths.
    #[must_use]
    pub fn filter_bank_rows(
        snapshot: &SubjectSnapshot,
        _mode: QuerySecurityMode,
        rows: &[BankStatementRow],
    ) -> RewrittenBankResult {
        let mut visible_rows = Vec::new();
        let mut masked_any = false;

        for row in rows {
            let effective_sensitive = row.is_sensitive || row.matched_sensitive_payroll;
            if !Self::can_view_entry(
                snapshot,
                effective_sensitive,
                row.is_executive_secret,
                row.executive_resource_id.as_deref(),
            ) {
                masked_any = true;
                continue;
            }
            let mut normalized = row.clone();
            normalized.is_sensitive = effective_sensitive;
            visible_rows.push(normalized);
        }

        RewrittenBankResult {
            visible_rows,
            obligations: ReportingObligations {
                masked_sensitive_rows: masked_any,
                anonymized_payroll_rollup: false,
            },
        }
    }

    /// Enforces `ERR_SENSITIVE_SCOPE_DENIED` on direct drill-down into a protected node.
    pub fn guard_drill_down(
        snapshot: &SubjectSnapshot,
        node_is_sensitive: bool,
        node_is_executive_secret: bool,
        executive_resource_id: Option<&str>,
    ) -> Result<(), SensitiveScopeDeniedError> {
        if Self::can_view_entry(
            snapshot,
            node_is_sensitive,
            node_is_executive_secret,
            executive_resource_id,
        ) {
            Ok(())
        } else {
            Err(SensitiveScopeDeniedError {
                code: ERR_SENSITIVE_SCOPE_DENIED.to_owned(),
                message: format!(
                    "persona `{}` cannot drill down into protected sensitive scope",
                    snapshot.active_persona.as_str()
                ),
            })
        }
    }

    /// Derives the server-authoritative [`SensitivityLevel`] from the actual visible journal lines
    /// returned to the caller so client request filters can NEVER suppress `AuditReadObligation` (`Δ1`).
    #[must_use]
    pub fn derive_ledger_sensitivity(visible_lines: &[JournalLineRow]) -> SensitivityLevel {
        let mut level = SensitivityLevel::Commercial;
        for line in visible_lines {
            if line.is_executive_secret {
                return SensitivityLevel::ExecutivePayroll;
            }
            if line.is_sensitive_entry {
                level = SensitivityLevel::PiiSubject;
            }
        }
        level
    }
}
