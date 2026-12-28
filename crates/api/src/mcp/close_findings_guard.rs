//! Scope and version guard for MCP `aifina_skd_close_run_month_checks_36` responses.
//!
//! Ensures the read-only close-check tool never forwards foreign-org references, unknown
//! catalog revisions, fabricated translations, or mutating fix commands.

use aifina_core::ProblemDetails;
use aifina_ledger::domain::month_close::finding_ref::{
    FINDING_REF_SCHEMA_V2, FindingReferenceV2, KNOWN_CATALOG_REVISIONS, validate_finding_ref,
};
use serde_json::{Map, Value, json};

const FORBIDDEN_ACTION_KEYS: &[&str] = &["fixCommand", "autoFixCommand", "commandKey", "mutation"];

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

fn strip_mutating_keys(obj: &mut Map<String, Value>) {
    for key in FORBIDDEN_ACTION_KEYS {
        obj.remove(*key);
    }
}

fn sanitize_row(
    row: &mut Value,
    expected_org: &str,
    expected_book: &str,
    expected_period: &str,
) -> Result<(), ProblemDetails> {
    let obj = row
        .as_object_mut()
        .ok_or_else(|| invalid("close finding row must be an object"))?;
    strip_mutating_keys(obj);
    let raw_ref = obj.get("finding_ref").or_else(|| obj.get("findingRef"));
    let Some(raw_ref) = raw_ref else {
        // Legacy v1 finding without origin provenance: read-only only, never guess a fix.
        obj.insert("readOnly".into(), Value::Bool(true));
        obj.insert("originConfirmed".into(), Value::Bool(false));
        obj.insert("autoFixAllowed".into(), Value::Bool(false));
        obj.insert("refreshRequired".into(), Value::Bool(true));
        return Ok(());
    };
    let parsed: FindingReferenceV2 = serde_json::from_value(raw_ref.clone())
        .map_err(|e| invalid(format!("invalid finding reference: {e}")))?;
    let unscoped = parsed.origin.org_id.is_empty() && parsed.origin.book_code.is_empty();
    if unscoped {
        validate_finding_ref(&parsed, "", "", expected_period, KNOWN_CATALOG_REVISIONS)?;
        obj.insert("readOnly".into(), Value::Bool(true));
        obj.insert("originConfirmed".into(), Value::Bool(false));
        obj.insert("autoFixAllowed".into(), Value::Bool(false));
        obj.insert("refreshRequired".into(), Value::Bool(true));
    } else {
        validate_finding_ref(
            &parsed,
            expected_org,
            expected_book,
            expected_period,
            KNOWN_CATALOG_REVISIONS,
        )?;
        obj.insert("readOnly".into(), Value::Bool(true));
        obj.insert("originConfirmed".into(), Value::Bool(true));
        obj.insert("autoFixAllowed".into(), Value::Bool(false));
        obj.insert("refreshRequired".into(), Value::Bool(false));
    }
    Ok(())
}

/// Validates and strips mutating keys from an `analytics.month_close_findings` MCP payload.
pub(super) fn filter_close_findings(
    mut payload: Value,
    expected_org: &str,
    expected_book: &str,
    expected_period: &str,
) -> Result<Value, ProblemDetails> {
    let root = payload
        .as_object_mut()
        .ok_or_else(|| invalid("close findings payload must be an object"))?;
    strip_mutating_keys(root);
    for list_key in ["rows", "unmappedLedgerBlockers"] {
        if let Some(items) = root.get_mut(list_key) {
            let arr = items
                .as_array_mut()
                .ok_or_else(|| invalid(format!("{list_key} must be an array")))?;
            for row in arr {
                sanitize_row(row, expected_org, expected_book, expected_period)?;
            }
        }
    }
    root.insert(
        "responseScope".into(),
        json!({
            "orgId": expected_org,
            "bookCode": expected_book,
            "postingPeriod": expected_period,
            "schemaVersion": FINDING_REF_SCHEMA_V2,
            "readOnly": true,
        }),
    );
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_ledger::domain::month_close::{
        finding_ref::{FindingScope, build_ledger_finding_ref},
        precheck::PrecheckSeverity,
    };

    fn scoped_ref(org: &str, book: &str, period: &str, code: &str) -> Value {
        let sc = FindingScope {
            org_id: org,
            book_code: book,
            posting_period: period,
            check_version: "chk-v1",
        };
        serde_json::to_value(
            build_ledger_finding_ref(&sc, code, PrecheckSeverity::Blocking, "C", true)
                .expect("build ref"),
        )
        .expect("json")
    }

    #[test]
    fn allows_same_scope_strips_mutating_keys_and_repeats_identically() {
        let payload = json!({
            "postingPeriod": "2026-12",
            "checksEvaluated": 36,
            "passed": false,
            "fixCommand": "ledger.month_close.run",
            "rows": [
                {
                    "rule_code": "MC-02",
                    "severity": "BLOCKING",
                    "object_ref": "C",
                    "message": "negative balance -500",
                    "fixCommand": "ledger.entry.post",
                    "finding_ref": scoped_ref("org_01JTESTA", "RSBU", "2026-12", "MC-01")
                }
            ],
            "unmappedLedgerBlockers": [
                {
                    "rule_code": "MC-21",
                    "severity": "BLOCKING",
                    "object_ref": "fbg_01J00000000000000000000001",
                    "message": "open quarantine",
                    "finding_ref": scoped_ref("org_01JTESTA", "RSBU", "2026-12", "MC-21")
                }
            ]
        });

        let out1 = filter_close_findings(payload.clone(), "org_01JTESTA", "RSBU", "2026-12")
            .expect("allowed");
        let out2 =
            filter_close_findings(payload, "org_01JTESTA", "RSBU", "2026-12").expect("replay");
        assert_eq!(out1, out2);
        assert!(out1.get("fixCommand").is_none());
        assert!(out1["rows"][0].get("fixCommand").is_none());
        assert_eq!(out1["rows"][0]["readOnly"], json!(true));
        assert_eq!(out1["rows"][0]["originConfirmed"], json!(true));
        assert_eq!(out1["rows"][0]["autoFixAllowed"], json!(false));
        assert_eq!(out1["unmappedLedgerBlockers"][0]["rule_code"], "MC-21");
        assert_eq!(out1["responseScope"]["orgId"], "org_01JTESTA");
        assert_eq!(out1["responseScope"]["readOnly"], json!(true));
    }

    #[test]
    fn refuses_cross_org_wrong_context_bad_version_and_marks_v1_readonly() {
        let foreign = json!({
            "postingPeriod": "2026-12",
            "rows": [{
                "rule_code": "MC-02",
                "finding_ref": scoped_ref("org_01JOTHER", "RSBU", "2026-12", "MC-01")
            }]
        });
        let err = filter_close_findings(foreign, "org_01JTESTA", "RSBU", "2026-12")
            .expect_err("foreign org");
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.auth.permission_denied")
        );

        let wrong_book = json!({
            "postingPeriod": "2026-12",
            "rows": [{
                "rule_code": "MC-02",
                "finding_ref": scoped_ref("org_01JTESTA", "MGMT", "2026-12", "MC-01")
            }]
        });
        let err = filter_close_findings(wrong_book, "org_01JTESTA", "RSBU", "2026-12")
            .expect_err("wrong book");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.ledger.finding_context_mismatch")
        );

        let mut bad_ver_ref = scoped_ref("org_01JTESTA", "RSBU", "2026-12", "MC-01");
        bad_ver_ref["schemaVersion"] = json!("99");
        let bad_ver = json!({
            "postingPeriod": "2026-12",
            "rows": [{ "rule_code": "MC-02", "finding_ref": bad_ver_ref }]
        });
        let err = filter_close_findings(bad_ver, "org_01JTESTA", "RSBU", "2026-12")
            .expect_err("bad version");
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.ledger.unsupported_finding_version")
        );

        // Legacy v1 finding without finding_ref is forced read-only with refreshRequired.
        let v1 = json!({
            "postingPeriod": "2026-12",
            "rows": [{
                "rule_code": "MC-01",
                "object_ref": "C",
                "autoFixCommand": "ledger.entry.post"
            }]
        });
        let out = filter_close_findings(v1, "org_01JTESTA", "RSBU", "2026-12").expect("v1 ok");
        assert!(out["rows"][0].get("autoFixCommand").is_none());
        assert_eq!(out["rows"][0]["readOnly"], json!(true));
        assert_eq!(out["rows"][0]["originConfirmed"], json!(false));
        assert_eq!(out["rows"][0]["autoFixAllowed"], json!(false));
        assert_eq!(out["rows"][0]["refreshRequired"], json!(true));

        // Unscoped v2 finding from legacy store adapter also stays read-only with refreshRequired.
        let unscoped = json!({
            "postingPeriod": "2026-12",
            "rows": [{
                "rule_code": "MC-02",
                "finding_ref": scoped_ref("", "", "2026-12", "MC-01")
            }]
        });
        let out = filter_close_findings(unscoped, "org_01JTESTA", "RSBU", "2026-12")
            .expect("unscoped v2 ok");
        assert_eq!(out["rows"][0]["originConfirmed"], json!(false));
        assert_eq!(out["rows"][0]["refreshRequired"], json!(true));
        assert_eq!(out["rows"][0]["autoFixAllowed"], json!(false));
    }
}
