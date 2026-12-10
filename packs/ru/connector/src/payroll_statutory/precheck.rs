//! Offline `libxml2` XSD and `KsRuleAst` + CEL precheck barrier for payroll statutory returns.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_ports::XsdValidationReport;
use aifina_tax::{
    domain::cel::{Aggregates, Predicate, RuleError},
    ports::CountryTaxPackRunner,
};
use aifina_xml_xsd::Libxml2XsdValidator;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawKsDelta {
    entry_kind: String,
    base_minor: String,
    metadata: String,
}

#[derive(Deserialize)]
struct FindingMeta {
    ks_id: String,
    severity: String,
    norm_ref: String,
    message_ru: String,
}

fn ks_err(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.ks_eval_invalid", detail.to_string()).with_status(422)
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
    let mut payload = Map::from_iter([
        ("form_knd".into(), Value::String(form_knd.to_owned())),
        ("rules".into(), Value::Array(ks_rules.to_vec())),
    ]);
    if let Some(obj) = ks_context.as_object() {
        payload.extend(obj.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    let snap = canonicalize_jcs_string(&Value::Object(payload)).map_err(ks_err)?;
    let deltas: Vec<RawKsDelta> =
        serde_json::from_str(&runner.run_period_procedure(KS_PROCEDURE, &snap)?).map_err(ks_err)?;

    let (mut findings, mut critical_ids, mut saw_summary) = (Vec::new(), BTreeSet::new(), false);
    for d in deltas {
        if d.entry_kind == "KS_FINDING" {
            let m: FindingMeta = serde_json::from_str(&d.metadata).map_err(ks_err)?;
            if m.severity == "critical_refusal" {
                critical_ids.insert(m.ks_id.clone());
            }
            findings.push(KsFinding {
                ks_id: m.ks_id,
                severity: m.severity,
                norm_ref: m.norm_ref,
                message_ru: m.message_ru,
            });
        } else if d.entry_kind == "KS_SUMMARY" {
            if d.base_minor.parse::<i64>().map_err(ks_err)? < 0 {
                return Err(ks_err("negative KS evaluation count"));
            }
            saw_summary = true;
        }
    }
    if !saw_summary {
        return Err(ks_err("missing KS_SUMMARY from RU_PAYROLL_KS_EVAL"));
    }

    let aggs = Arc::new(Aggregates::default());
    let mut cel_failed = Vec::new();
    for (rule_id, expr) in cel_controls {
        let ok = Predicate::compile(expr)
            .map_err(RuleError::problem)?
            .evaluate(cel_facts, Arc::clone(&aggs), 2, || || false)
            .map_err(RuleError::problem)?;
        if !ok {
            cel_failed.push(rule_id.clone());
            critical_ids.insert(rule_id.clone());
        }
    }
    Ok((
        findings,
        cel_failed,
        i64::try_from(critical_ids.len()).map_err(ks_err)?,
    ))
}

/// Constructs RFC 9457 `422 aifina.tax.ks_critical_refusal` without echoing raw PII.
#[must_use]
pub fn ks_critical_refusal(findings: &[KsFinding], cel_failed: &[String]) -> ProblemDetails {
    let mut codes: BTreeSet<&str> = findings
        .iter()
        .filter(|f| f.severity == "critical_refusal")
        .map(|f| f.ks_id.as_str())
        .collect();
    codes.extend(cel_failed.iter().map(String::as_str));
    ProblemDetails::from_code(
        "aifina.tax.ks_critical_refusal",
        format!(
            "critical KS refusal: {}",
            codes.into_iter().collect::<Vec<_>>().join(", ")
        ),
    )
    .with_status(422)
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
