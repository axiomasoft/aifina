//! Generic control-ratio (`CountryTaxPackRunner`) and CEL precheck barrier.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::adapters::dispatch::PackHost;
use crate::domain::cel::{Aggregates, Predicate, RuleError};
use crate::ports::CountryTaxPackRunner;

/// Single control-ratio finding emitted by pack procedure or CEL evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlFinding {
    /// Stable control identifier.
    pub ks_id: String,
    /// Severity (`critical_refusal` or `warning`).
    pub severity: String,
    /// Statutory norm reference.
    pub norm_ref: String,
    /// Human-readable diagnostic (strictly PII-free).
    #[serde(alias = "message_ru")]
    pub message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawControlDelta {
    entry_kind: String,
    base_minor: String,
    metadata: String,
}

#[derive(Deserialize)]
struct FindingMeta {
    ks_id: String,
    severity: String,
    norm_ref: String,
    #[serde(alias = "message_ru")]
    message: String,
}

fn control_err(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.ks_eval_invalid", detail.to_string()).with_status(422)
}

/// Validates compiled statutory XML through [`PackHost::validate`].
pub fn validate_xml_with_host(
    host: &impl PackHost,
    schema_id: &str,
    xsd_text: &str,
    xml_bytes: &[u8],
) -> Result<(), ProblemDetails> {
    host.validate(schema_id, xsd_text, xml_bytes)
}

/// Evaluates both pack control-ratio procedure and signed CEL controls (Zero-Float).
pub fn evaluate_controls_and_cel(
    runner: &mut impl CountryTaxPackRunner,
    procedure_code: &str,
    form_code: &str,
    rules: &[Value],
    context: &Value,
    cel_controls: &BTreeMap<String, String>,
    cel_facts: &BTreeMap<String, cel::Value>,
) -> Result<(Vec<ControlFinding>, Vec<String>, i64), ProblemDetails> {
    let mut payload = Map::from_iter([
        ("form_knd".into(), Value::String(form_code.to_owned())),
        ("rules".into(), Value::Array(rules.to_vec())),
    ]);
    if let Some(obj) = context.as_object() {
        payload.extend(obj.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    let snap = canonicalize_jcs_string(&Value::Object(payload)).map_err(control_err)?;
    let deltas: Vec<RawControlDelta> =
        serde_json::from_str(&runner.run_period_procedure(procedure_code, &snap)?)
            .map_err(control_err)?;

    let (mut findings, mut critical_ids, mut saw_summary) = (Vec::new(), BTreeSet::new(), false);
    for d in deltas {
        if d.entry_kind == "KS_FINDING" {
            let m: FindingMeta = serde_json::from_str(&d.metadata).map_err(control_err)?;
            if m.severity == "critical_refusal" {
                critical_ids.insert(m.ks_id.clone());
            }
            findings.push(ControlFinding {
                ks_id: m.ks_id,
                severity: m.severity,
                norm_ref: m.norm_ref,
                message: m.message,
            });
        } else if d.entry_kind == "KS_SUMMARY" {
            if d.base_minor.parse::<i64>().map_err(control_err)? < 0 {
                return Err(control_err("negative control evaluation count"));
            }
            saw_summary = true;
        }
    }
    if !saw_summary {
        return Err(control_err(format!(
            "missing KS_SUMMARY from {procedure_code}"
        )));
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
        i64::try_from(critical_ids.len()).map_err(control_err)?,
    ))
}

/// Constructs RFC 9457 `422 aifina.tax.ks_critical_refusal` without echoing raw PII.
#[must_use]
pub fn critical_control_refusal(
    findings: &[ControlFinding],
    cel_failed: &[String],
) -> ProblemDetails {
    let mut codes: BTreeSet<&str> = findings
        .iter()
        .filter(|f| f.severity == "critical_refusal")
        .map(|f| f.ks_id.as_str())
        .collect();
    codes.extend(cel_failed.iter().map(String::as_str));
    aifina_core::problem_from_code(
        "aifina.tax.ks_critical_refusal",
        format!(
            "critical KS refusal: {}",
            codes.into_iter().collect::<Vec<_>>().join(", ")
        ),
    )
    .with_status(422)
}
