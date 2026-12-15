//! Offline `libxml2` XSD and `KsRuleAst` + CEL precheck barrier for payroll statutory returns.

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;
use aifina_ports::XsdValidationReport;
use aifina_tax::{
    adapters::precheck::{ControlFinding, critical_control_refusal, evaluate_controls_and_cel},
    ports::CountryTaxPackRunner,
};
use aifina_xml_xsd::Libxml2XsdValidator;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// WASM procedure code for deterministic `O(N)` `KsRuleAst` evaluation.
pub const KS_PROCEDURE: &str = "RU_PAYROLL_KS_EVAL";

/// Single control-ratio finding emitted by `KsRuleAst` or CEL evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KsFinding {
    /// Stable KS identifier.
    pub ks_id: String,
    /// Severity (`critical_refusal` or `warning`).
    pub severity: String,
    /// Statutory norm reference.
    pub norm_ref: String,
    /// Human-readable diagnostic (strictly PII-free).
    pub message_ru: String,
}

impl From<ControlFinding> for KsFinding {
    fn from(f: ControlFinding) -> Self {
        Self {
            ks_id: f.ks_id,
            severity: f.severity,
            norm_ref: f.norm_ref,
            message_ru: f.message,
        }
    }
}

/// Complete offline qualification outcome before snapshot persistence or signing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckOutcome {
    /// Verified offline `libxml2` XSD validation report.
    pub xsd_report: XsdValidationReport,
    /// All failed `KsRuleAst` findings.
    pub ks_findings: Vec<KsFinding>,
    /// All failed CEL control IDs from signed `report_mappings.json`.
    pub cel_failed: Vec<String>,
    /// Total count of critical refusal findings blocking signature/submission.
    pub critical_refusal_count: i64,
}

/// Validates compiled statutory XML strictly offline against pinned XSD bytes via `libxml2`.
pub fn validate_xml_offline(
    schema_id: &str,
    xsd_bytes: &[u8],
    xml_bytes: &[u8],
) -> Result<XsdValidationReport, ProblemDetails> {
    let report = Libxml2XsdValidator::validate_with_xsd_bytes(xml_bytes, xsd_bytes, schema_id)
        .map_err(|p| p.with_status(422))?;
    if report.engine != Libxml2XsdValidator::ENGINE {
        return Err(ProblemDetails::from_code(
            "aifina.parser.xsd_engine_mismatch",
            format!(
                "expected `{}`, got `{}`",
                Libxml2XsdValidator::ENGINE,
                report.engine
            ),
        )
        .with_status(500));
    }
    if !report.valid {
        let first = report
            .violations
            .first()
            .map_or("schema violation", |v| v.message.as_str());
        return Err(ProblemDetails::from_code(
            "aifina.parser.xsd_invalid",
            format!("offline XSD failed for `{schema_id}`: {first}"),
        )
        .with_status(422));
    }
    Ok(report)
}

/// Evaluates both `KsRuleAst` (via `RU_PAYROLL_KS_EVAL`) and signed CEL controls (Zero-Float).
pub fn evaluate_ks_and_cel(
    runner: &mut impl CountryTaxPackRunner,
    form_knd: &str,
    ks_rules: &[Value],
    ks_context: &Value,
    cel_controls: &BTreeMap<String, String>,
    cel_facts: &BTreeMap<String, cel::Value>,
) -> Result<(Vec<KsFinding>, Vec<String>, i64), ProblemDetails> {
    let mut payload = serde_json::Map::from_iter([
        ("form_knd".into(), Value::String(form_knd.to_owned())),
        ("rules".into(), Value::Array(ks_rules.to_vec())),
    ]);
    if let Some(obj) = ks_context.as_object() {
        payload.extend(obj.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    let snapshot = aifina_core::canonicalize_jcs_string(&Value::Object(payload)).map_err(|e| {
        ProblemDetails::from_code("aifina.tax.ks_evaluation_failed", e.to_string()).with_status(422)
    })?;
    let (findings, cel_failed, critical_count) =
        evaluate_controls_and_cel(runner, KS_PROCEDURE, &snapshot, cel_controls, cel_facts)?;
    Ok((
        findings.into_iter().map(KsFinding::from).collect(),
        cel_failed,
        critical_count,
    ))
}

/// Constructs RFC 9457 `422 aifina.tax.ks_critical_refusal` without echoing raw PII.
#[must_use]
pub fn ks_critical_refusal(findings: &[KsFinding], cel_failed: &[String]) -> ProblemDetails {
    let generic: Vec<ControlFinding> = findings
        .iter()
        .map(|f| ControlFinding {
            ks_id: f.ks_id.clone(),
            severity: f.severity.clone(),
            norm_ref: f.norm_ref.clone(),
            message: f.message_ru.clone(),
        })
        .collect();
    critical_control_refusal(&generic, cel_failed)
}

/// Runs offline XSD + `KsRuleAst` + CEL precheck, returning `422` on critical KS failure.
#[expect(
    clippy::too_many_arguments,
    reason = "Precheck binds runner, schema/XML bytes, KS rules/context, and CEL controls/facts"
)]
pub fn run_precheck(
    runner: &mut impl CountryTaxPackRunner,
    form_knd: &str,
    schema_id: &str,
    xsd_bytes: &[u8],
    xml_bytes: &[u8],
    ks_rules: &[Value],
    ks_context: &Value,
    cel_controls: &BTreeMap<String, String>,
    cel_facts: &BTreeMap<String, cel::Value>,
) -> Result<PrecheckOutcome, ProblemDetails> {
    let xsd_report = validate_xml_offline(schema_id, xsd_bytes, xml_bytes)?;
    let (ks_findings, cel_failed, critical_refusal_count) = evaluate_ks_and_cel(
        runner,
        form_knd,
        ks_rules,
        ks_context,
        cel_controls,
        cel_facts,
    )?;
    if critical_refusal_count > 0 {
        return Err(ks_critical_refusal(&ks_findings, &cel_failed));
    }
    Ok(PrecheckOutcome {
        xsd_report,
        ks_findings,
        cel_failed,
        critical_refusal_count,
    })
}
