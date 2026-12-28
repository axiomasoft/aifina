//! Conversation provenance and model-facing egress rules.
use aifina_core::{ProblemDetails, WireMoney};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// A conversation can acquire external content, never lose that provenance.
#[derive(Default, Debug, Eq, PartialEq)]
pub struct Taint(bool);
impl Taint {
    /// Observe external document or search content.
    pub fn external(&mut self) {
        self.0 = true;
    }
    /// Require a database-resolved preview at least for tainted threads.
    pub fn requires_server_diff(&self) -> bool {
        self.0
    }
}

/// Reject all nine locked commands even on behalf of a human approver.
pub fn guard(key: &str, role: &str) -> Result<(), ProblemDetails> {
    if aifina_authz::is_ai_forbidden_key(key)
        || (matches!(key, "payroll_compensation" | "payroll.summary")
            && !matches!(role, "hr_payroll" | "chief_accountant"))
    {
        return Err(ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "Tool or data category denied",
        )
        .with_status(403));
    }
    Ok(())
}

/// Reject raw numeric filters, including nested arrays. Typed money stays on the decimal wire.
pub fn filters(value: &Value, role: &str) -> Result<(), ProblemDetails> {
    match value {
        Value::String(s) => guard(s, role),
        Value::Number(_) => Err(invalid()),
        Value::Array(a) => a.iter().try_for_each(|v| filters(v, role)),
        Value::Object(o) if o.contains_key("minor") => {
            serde_json::from_value::<WireMoney>(value.clone())
                .map(|_| ())
                .map_err(|_| invalid())
        }
        Value::Object(o) => o.iter().try_for_each(|(k, v)| {
            guard(k, role)?;
            filters(v, role)
        }),
        _ => Ok(()),
    }
}
fn invalid() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.ai.raw_number_forbidden",
        "Use a verified metric reference",
    )
    .with_status(422)
}

/// Validate literal model prose and resolve only the supplied metric slots.
pub struct ZeroRawNumberValidator;
impl ZeroRawNumberValidator {
    /// Normalize before scanning to prevent split or compatibility digit escapes.
    pub fn validate(
        text: &str,
        metrics: &std::collections::BTreeMap<String, WireMoney>,
    ) -> Result<String, ProblemDetails> {
        static FORMAT: LazyLock<Result<Regex, regex::Error>> =
            LazyLock::new(|| Regex::new(r"\p{Cf}"));
        let normalized = text.nfkc().collect::<String>();
        let clean = FORMAT
            .as_ref()
            .map_err(|_| invalid())?
            .replace_all(&normalized, "");
        let literal = |s: &str| !s.contains(['{', '}']) && !s.chars().any(char::is_numeric);
        let mut rest = clean.as_ref();
        while let Some((before, slot)) = rest.split_once("{{metric_ref:") {
            let (id, after) = slot.split_once("}}").ok_or_else(invalid)?;
            if !literal(before) || id.is_empty() || !metrics.contains_key(id) {
                return Err(invalid());
            }
            rest = after;
        }
        if !literal(rest) {
            return Err(invalid());
        }
        Ok(clean.into_owned())
    }
}

/// Bound the inline rows while preserving exact full-selection aggregates and custody metadata.
pub struct SafePageBuilder;
impl SafePageBuilder {
    /// Reject mixed currencies and overflow instead of producing an approximate total.
    pub fn build(
        rows: &[Value],
        claim: Option<impl Serialize>,
    ) -> Result<impl Serialize, ProblemDetails> {
        if rows.len() > 15 && claim.is_none() {
            return Err(invalid());
        }
        let mut total: Option<WireMoney> = None;
        for row in rows {
            if let Some(raw) = row.get("amount") {
                let money: WireMoney =
                    serde_json::from_value(raw.clone()).map_err(|_| invalid())?;
                let sum = total.get_or_insert(WireMoney::new(0, money.currency));
                sum.minor = sum
                    .minor
                    .checked_add(money.minor_in(sum.currency).map_err(|_| invalid())?)
                    .ok_or_else(invalid)?;
            }
        }
        Ok(serde_json::json!({"rows":&rows[..rows.len().min(15)],"total":total,"claimCheck":claim}))
    }
}
