//! Server-side operation classification registry (`OperationLicenseClass`) and
//! `YYYY-MM` period parsing helpers.
//!
//! Server NEVER trusts slot/period/actor claims from client request payloads;
//! HTTP routes and `CommandBus` keys are classified strictly server-side.

use aifina_core::ProblemDetails;
use jiff::Timestamp;

/// Server-side classification of commands and HTTP routes (NEVER trusted from client payload).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationLicenseClass {
    /// Diagnostics (`GET /api/v1/org/entitlements`).
    EntitlementDiagnostics,
    /// Offline `.axlic` activation (`POST /api/v1/org/entitlements/activate-axlic`, `lic.envelope.override`).
    LicenseActivation,
    /// Any read-only query, report, PDF/A, XLSX, Art. 93 or archive export (`INV-BILL-2`).
    ReadOrExport,
    /// Control-plane non-commercial session/DR action (`org.switch`, `personas.activate`, `authority.claim_dr_writer`).
    ControlPlaneNonCommercial,
    /// Tax calculation over already-installed `.atcp` packs (`INV-REGC-9`).
    InstalledPackTaxCalculation,
    /// Downloading new `.atcp` packs or submitting returns over paid TKS gateway (`Plane B`).
    PlaneBCloudDownloadOrTks,
    /// Statutory completion (`MonthCloseDAG`, red storno, corrective UKD/ISF, BFO/declarations, Art. 93).
    StatutoryCompletion {
        /// Optional configuration slot associated with the statutory action.
        slot_hint: Option<&'static str>,
    },
    /// Commercial write gated by a specific `Tariffler` slot (`exempts_super_admin = false`).
    SlotScopedMutation {
        /// Required slot in `planeCTariffler.activeSlots`.
        required_slot: &'static str,
    },
    /// Standard commercial accounting/operational mutation (`app:accounting`).
    StandardCommercialMutation,
}

/// Authoritative server-side classification of HTTP route `(method, path)`.
#[must_use]
pub fn classify_http_operation(method: &str, path: &str) -> OperationLicenseClass {
    if path == "/api/v1/org/entitlements" && method.eq_ignore_ascii_case("GET") {
        return OperationLicenseClass::EntitlementDiagnostics;
    }
    if path == "/api/v1/org/entitlements/activate-axlic" && method.eq_ignore_ascii_case("POST") {
        return OperationLicenseClass::LicenseActivation;
    }
    if method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD") {
        return OperationLicenseClass::ReadOrExport;
    }
    if path.starts_with("/api/v1/reports/export/")
        || path == "/api/v1/reports/semantic/query"
        || path == "/api/v1/reports/semantic/describe"
        || path == "/api/v1/assistant/report"
        || path == "/api/v1/reports/fls-ledger"
        || path == "/api/v1/migration/mode/export-snapshot"
        || (path.starts_with("/api/v1/docs/primary/") && path.ends_with("/render-pdf"))
    {
        return OperationLicenseClass::ReadOrExport;
    }
    if path == "/api/v1/org/switch"
        || path == "/api/v1/personas/activate"
        || path == "/api/v1/personas/ws-ticket"
        || path == "/api/v1/personas/approvals/decide"
        || (path.starts_with("/api/v1/personas/approvals/") && path.ends_with("/decide"))
        || path == "/api/v1/authority/claim-dr-writer"
        || path == "/api/v1/authz/roles/clone"
        || path == "/api/v1/authz/roles/grant"
    {
        return OperationLicenseClass::ControlPlaneNonCommercial;
    }
    if path.ends_with("/red-storno")
        || path == "/api/v1/ledger/holding/eliminate"
        || path.starts_with("/api/v1/ledger/periods/")
        || path == "/api/v1/tax/bfo/generate"
        || path == "/api/v1/tax/bfo/seal-year"
        || (path.starts_with("/api/v1/tax/demands/") && path.ends_with("/build-package"))
    {
        let slot_hint = if path == "/api/v1/ledger/holding/eliminate" {
            Some("conf:holding_vgo")
        } else {
            None
        };
        return OperationLicenseClass::StatutoryCompletion { slot_hint };
    }
    if path == "/api/v1/tax/calculations/run" {
        return OperationLicenseClass::InstalledPackTaxCalculation;
    }
    if path == "/api/v1/tax/regcontent/apply-bundle"
        || path == "/api/v1/statutory/reports/submit"
        || (path.starts_with("/api/v1/tax/returns/") && path.ends_with("/submit"))
    {
        return OperationLicenseClass::PlaneBCloudDownloadOrTks;
    }
    if path.starts_with("/api/v1/seams/construction/") {
        return OperationLicenseClass::SlotScopedMutation {
            required_slot: "conf:construction",
        };
    }
    OperationLicenseClass::StandardCommercialMutation
}

/// Authoritative server-side classification of `CommandBus` `command_key`.
#[must_use]
pub fn classify_command_operation(command_key: &str) -> OperationLicenseClass {
    match command_key {
        "lic.envelope.override" => OperationLicenseClass::LicenseActivation,
        "org.switch"
        | "personas.activate"
        | "personas.approvals.decide"
        | "authz.roles.clone"
        | "authz.roles.grant"
        | "agent.meter_window"
        | "authority.claim_dr_writer" => OperationLicenseClass::ControlPlaneNonCommercial,
        "reports.export_xlsx"
        | "agent.record_tool_result"
        | "reports.render_pdf"
        | "migration.mode.export_snapshot"
        | "doc.archive.export_93nk" => OperationLicenseClass::ReadOrExport,
        "ledger.red_storno"
        | "ledger.entry.reverse"
        | "ledger.month_close.run"
        | "ledger.period.soft_close"
        | "ledger.period.hard_seal"
        | "tax.compile_return"
        | "tax.bfo.generate"
        | "tax.bfo.seal_year"
        | "doc.primary.ukd_correction" => {
            OperationLicenseClass::StatutoryCompletion { slot_hint: None }
        }
        "ledger.holding.consolidate" => OperationLicenseClass::StatutoryCompletion {
            slot_hint: Some("conf:holding_vgo"),
        },
        "tax.calculation.run" => OperationLicenseClass::InstalledPackTaxCalculation,
        "tax.regcontent.apply_bundle"
        | "tax.regcontent.download"
        | "statutory.submit_report"
        | "tax.declaration.sign_submit" => OperationLicenseClass::PlaneBCloudDownloadOrTks,
        k if k.starts_with("catering.") => OperationLicenseClass::SlotScopedMutation {
            required_slot: "conf:resto",
        },
        k if k.starts_with("construction.") || k.starts_with("seams.construction.") => {
            OperationLicenseClass::SlotScopedMutation {
                required_slot: "conf:construction",
            }
        }
        k if k.starts_with("stock.") || k.starts_with("inventory.") => {
            OperationLicenseClass::SlotScopedMutation {
                required_slot: "conf:trade_warehouse",
            }
        }
        k if k.starts_with("sellers.") || k.starts_with("marketplaces.") => {
            OperationLicenseClass::SlotScopedMutation {
                required_slot: "conf:marketplace_sellers",
            }
        }
        "hr.staffing_slot.create"
        | "hr.order.hire"
        | "hr.order.terminate"
        | "payroll.run.calculate"
        | "payroll.run.post"
        | "payroll.npd.confirm_receipt"
        | "payroll.zup.import_reflection" => OperationLicenseClass::StandardCommercialMutation,
        k if k.starts_with("payroll.") || k.starts_with("hr.") => {
            OperationLicenseClass::SlotScopedMutation {
                required_slot: "conf:payroll_zup",
            }
        }
        k if k.starts_with("ai.") || k.starts_with("controllm.") => {
            OperationLicenseClass::SlotScopedMutation {
                required_slot: "addon:ai_autopilot",
            }
        }
        _ => OperationLicenseClass::StandardCommercialMutation,
    }
}

/// Select the payroll write class and derived setting from the same verified slot set.
/// The caller must admit the returned class before persisting the setting.
pub fn payroll_write_class(
    command: &str,
    eval: &crate::EntitlementEvaluationResult,
) -> Option<(OperationLicenseClass, &'static str)> {
    if !command.starts_with("hr.") && !command.starts_with("payroll.") {
        return None;
    }
    const SLOT: &str = "conf:payroll_zup";
    if eval.verdict.plane_c.active_slots.contains(SLOT) {
        Some((
            OperationLicenseClass::SlotScopedMutation {
                required_slot: SLOT,
            },
            "ZUP_FULL",
        ))
    } else {
        Some((classify_command_operation(command), "M1_LITE"))
    }
}

/// Parses `YYYY-MM` into `(year, month)` validating `1..=12`.
pub fn parse_period_ym(period: &str) -> Result<(i32, u8), ProblemDetails> {
    let trimmed = period.trim();
    let Some((y_s, m_s)) = trimmed.split_once('-') else {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid YYYY-MM period `{period}`"),
        ));
    };
    if y_s.len() != 4 || m_s.len() != 2 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid YYYY-MM period `{period}`"),
        ));
    }
    let y = y_s.parse::<i32>().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid year in period `{period}`"),
        )
    })?;
    let m = m_s.parse::<u8>().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid month in period `{period}`"),
        )
    })?;
    if !(1..=12).contains(&m) {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("month out of range 1..=12 in `{period}`"),
        ));
    }
    Ok((y, m))
}

/// Extracts `YYYY-MM` from Unix epoch seconds (UTC).
#[must_use]
pub fn extract_period_ym_from_epoch_secs(epoch_secs: i64) -> String {
    let ts = Timestamp::from_second(epoch_secs).unwrap_or(Timestamp::UNIX_EPOCH);
    let dt = ts.to_zoned(jiff::tz::TimeZone::UTC).date();
    format!("{:04}-{:02}", dt.year(), dt.month())
}
