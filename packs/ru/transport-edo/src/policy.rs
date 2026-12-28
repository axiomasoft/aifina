//! `.atcp`-driven RU EDO policy (`packs/ru/atcp/catalogs/edo_policy.json`) and [`RuUsCutoffPolicy`].

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use erp_sdk_edo::{
    OperatorCode, ReceiptCutoffPolicy, ReceiptMode, RoutingPreflight, TechAckKind, TechAckPayload,
    domain::invalid,
};
use encoding_rs::WINDOWS_1251;
use aifina_core::{BusinessDate, ProblemDetails};
use aifina_ports::XsdValidator;
use serde::{Deserialize, Serialize};

/// Raw JSON catalog shipped in `packs/ru/atcp/catalogs/edo_policy.json`.
pub const BUNDLED_RU_EDO_POLICY_JSON: &str = include_str!("../../atcp/catalogs/edo_policy.json");

/// Declarative RU EDO policy loaded from `packs/ru/atcp/catalogs/edo_policy.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuEdoPolicy {
    /// Policy schema version.
    pub schema_version: u32,
    /// ISO jurisdiction code (`"RU"`).
    pub jurisdiction: String,
    /// First inclusive date where only Universal Messages (US) apply (prior dates use dual receipts).
    pub universal_message_only_cutoff_date: BusinessDate,
    /// Maximum documents permitted per roaming transport envelope (RU roaming law: `1`).
    pub roaming_max_documents_per_envelope: usize,
    /// Mapping from RU participant ID prefix (`2BM`, `2BE`) to normalized operator code.
    pub operator_prefixes: BTreeMap<String, String>,
    /// Mapping from generic [`TechAckKind`] wire name to RU US numeric/symbolic code.
    pub tech_ack_wire_codes: BTreeMap<String, String>,
    /// Offline XSD schema identifier for Universal Message XML validation.
    pub us_schema_id: String,
}

impl RuEdoPolicy {
    /// Parses a [`RuEdoPolicy`] from canonical JSON bytes/string (from signed `.atcp` catalog).
    pub fn from_json_str(raw: &str) -> Result<Self, ProblemDetails> {
        let policy: Self = serde_json::from_str(raw).map_err(invalid)?;
        if policy.roaming_max_documents_per_envelope == 0 {
            return Err(invalid("roamingMaxDocumentsPerEnvelope must be >= 1"));
        }
        if policy.us_schema_id.trim().is_empty() {
            return Err(invalid("usSchemaId must not be empty"));
        }
        Ok(policy)
    }

    /// Loads [`RuEdoPolicy`] from a catalog JSON file on disk (e.g. `packs/ru/atcp/catalogs/edo_policy.json`).
    pub fn from_file(path: &Path) -> Result<Self, ProblemDetails> {
        let raw = std::fs::read_to_string(path).map_err(invalid)?;
        Self::from_json_str(&raw)
    }

    /// Loads the catalog bundled with `packs/ru/atcp/catalogs/edo_policy.json`.
    pub fn load_bundled() -> Result<Self, ProblemDetails> {
        Self::from_json_str(BUNDLED_RU_EDO_POLICY_JSON)
    }

    /// Resolves counterparty routing and roaming constraints from `operator_prefixes`.
    pub fn resolve_routing(
        &self,
        sender_operator: &OperatorCode,
        counterparty_participant_id: &str,
    ) -> Result<RoutingPreflight, ProblemDetails> {
        let (prefix, suffix) = counterparty_participant_id
            .split_once('-')
            .filter(|(_, s)| !s.is_empty())
            .ok_or_else(|| invalid("counterparty participant id must have `<prefix>-<id>` form"))?;
        let _ = suffix;
        let target_op = self
            .operator_prefixes
            .get(prefix)
            .ok_or_else(|| invalid(format!("unknown RU EDO participant prefix `{prefix}`")))?;
        let target_code = OperatorCode::parse(target_op)?;
        let is_roaming = target_code.normalized() != sender_operator.normalized();
        let max_docs = if is_roaming {
            self.roaming_max_documents_per_envelope
        } else {
            usize::MAX
        };
        Ok(RoutingPreflight {
            counterparty_participant_id: counterparty_participant_id.to_owned(),
            operator_code: target_code,
            is_roaming,
            max_documents_per_envelope: max_docs,
        })
    }

    /// Resolves the RU US wire code (`1999`, `2007`, `2999`, `3999`, `4002`, `4003`) for `kind`.
    pub fn wire_code_for(&self, kind: TechAckKind) -> Result<&str, ProblemDetails> {
        let key = serde_json::to_value(kind)
            .map_err(invalid)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid("non-string TechAckKind"))?;
        self.tech_ack_wire_codes
            .get(&key)
            .map(String::as_str)
            .ok_or_else(|| invalid(format!("no RU wire code configured for `{key}`")))
    }
}

/// [`ReceiptCutoffPolicy`] driven strictly by `packs/ru/atcp/catalogs/edo_policy.json` (0 hardcoded dates).
#[derive(Clone, Debug)]
pub struct RuUsCutoffPolicy {
    policy: Arc<RuEdoPolicy>,
}

impl RuUsCutoffPolicy {
    /// Constructs a cutoff policy backed by `policy`.
    #[must_use]
    pub fn new(policy: Arc<RuEdoPolicy>) -> Self {
        Self { policy }
    }

    /// Loads the cutoff policy directly from a JSON string (`.atcp` payload).
    pub fn from_json_str(raw: &str) -> Result<Self, ProblemDetails> {
        Ok(Self::new(Arc::new(RuEdoPolicy::from_json_str(raw)?)))
    }

    /// Loads the cutoff policy from `packs/ru/atcp/catalogs/edo_policy.json` on disk.
    pub fn from_file(path: &Path) -> Result<Self, ProblemDetails> {
        Ok(Self::new(Arc::new(RuEdoPolicy::from_file(path)?)))
    }

    /// Returns the underlying [`RuEdoPolicy`].
    #[must_use]
    pub fn policy(&self) -> &RuEdoPolicy {
        self.policy.as_ref()
    }
}

impl ReceiptCutoffPolicy for RuUsCutoffPolicy {
    fn receipt_mode_on(&self, _operator: &OperatorCode, date: BusinessDate) -> ReceiptMode {
        if date.inner() < self.policy.universal_message_only_cutoff_date.inner() {
            ReceiptMode::DualLegacyAndStandard
        } else {
            ReceiptMode::StandardOnly
        }
    }
}

#[derive(Serialize)]
#[serde(rename = "УниверсальноеСообщение")]
struct UniversalMessageXml<'a> {
    #[serde(rename = "@Код")]
    code: &'a str,
    #[serde(rename = "Причина", skip_serializing_if = "Option::is_none")]
    reason_text: Option<&'a str>,
}

/// Returns pre-encoded acknowledgement bytes or builds + XSD-validates CP1251 RU Universal Message XML.
pub(crate) fn encode_universal_message_xml(
    policy: &RuEdoPolicy,
    validator: &dyn XsdValidator,
    kind: TechAckKind,
    payload: &TechAckPayload,
) -> Result<Vec<u8>, ProblemDetails> {
    let configured = policy.wire_code_for(kind)?;
    let code = payload.wire_code.as_deref().unwrap_or(configured);
    if code != configured && !(kind == TechAckKind::Rejection && code == "BLRAPN") {
        return Err(invalid("unexpected acknowledgement wire code"));
    }
    if let Some(raw) = &payload.body_bytes {
        if raw.is_empty() {
            return Err(invalid("empty acknowledgement XML body"));
        }
        validate_xml(validator, &policy.us_schema_id, raw)?;
        check_preencoded(raw, code)?;
        return Ok(raw.to_vec());
    }
    let doc = UniversalMessageXml {
        code,
        reason_text: payload.reason_text.as_deref(),
    };
    let body = quick_xml::se::to_string(&doc).map_err(invalid)?;
    let xml = format!(r#"<?xml version="1.0" encoding="windows-1251"?>{body}"#);
    let (encoded, _, had_unmappable) = WINDOWS_1251.encode(&xml);
    if had_unmappable {
        return Err(invalid(
            "universal message contains characters outside Windows-1251",
        ));
    }
    let bytes = encoded.into_owned();
    validate_xml(validator, &policy.us_schema_id, &bytes)?;
    Ok(bytes)
}

fn validate_xml(
    validator: &dyn XsdValidator,
    schema_id: &str,
    bytes: &[u8],
) -> Result<(), ProblemDetails> {
    let report = validator.validate(bytes, schema_id)?;
    if report.schema_id != schema_id || !report.valid || !report.violations.is_empty() {
        let joined = report
            .violations
            .iter()
            .map(|v| v.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(invalid(format!(
            "universal message XSD validation failed: {joined}"
        )));
    }
    Ok(())
}

// The XSD cannot bind a supplied body to the operation that selected the receipt policy.
fn check_preencoded(raw: &[u8], expected: &str) -> Result<(), ProblemDetails> {
    use quick_xml::{Reader, events::Event};
    use std::borrow::Cow;

    #[derive(Deserialize)]
    enum Root {
        #[serde(rename = "УниверсальноеСообщение")]
        Message {
            #[serde(rename = "@Код")]
            code: String,
        },
    }

    let mut reader = Reader::from_reader(raw);
    let encoding = match reader.read_event().map_err(invalid)? {
        Event::Decl(decl) => decl
            .encoding()
            .transpose()
            .map_err(invalid)?
            .map(Cow::into_owned),
        _ => None,
    };
    let text = match encoding.as_deref() {
        Some(e) if e.eq_ignore_ascii_case(b"windows-1251") => WINDOWS_1251
            .decode_without_bom_handling_and_without_replacement(raw)
            .ok_or_else(|| invalid("invalid Windows-1251 XML"))?,
        Some(e) if !e.eq_ignore_ascii_case(b"UTF-8") => {
            return Err(invalid("unsupported XML encoding"));
        }
        _ => Cow::Borrowed(std::str::from_utf8(raw).map_err(invalid)?),
    };
    let Root::Message { code } = quick_xml::de::from_str(&text).map_err(invalid)?;
    if code != expected {
        return Err(invalid(
            "acknowledgement XML does not match the requested wire code",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod acknowledgement_tests;
